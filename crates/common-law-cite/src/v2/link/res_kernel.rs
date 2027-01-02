//! Pure-Rust AVX2+FMA INT8 inference kernel for residual citation resolution (`CRG1`).
//!
//! Zero external runtime dependencies: loads compact per-row symmetric INT8 weights (~61 KiB),
//! unpacks once at load time into L1-resident `[out/16][in][16]` panels, `k`-major sparse input
//! tables (`c_enc_xc`, `g_proj_0`), and fused `W_ov = W_proj @ W_v` for `k == 1` slots.
//! Dispatches to 6x16 register-blocked AVX2+FMA GEMMs, zero-skip fused `c_enc`/`g_proj`+LN+SiLU,
//! transposed-`K,V` zero-stall in-register AVX2 attention, degree-5 Estrin `exp2`, and dense
//! multiplicity-pruned document-graph LOO pooling, with a portable scalar fallback.

use crate::fx::FxMap;
use crate::model::Form;
use crate::v2::ir::{CiteId, CiteKind, ParsedCite, RefCite};
use crate::v2::lex::SimdMode;
use crate::v2::link::cluster::CiteMeta;
use crate::v2::link::residual::{
    ResidualDoc, ResidualTarget, SlotKind, RESIDUAL_C_FEATS, RESIDUAL_M_FEATS,
};
use crate::v2::link::resolve::ResolutionSlot;
use crate::v2::link::{clear_fx_map, ResolvedCite, Scratch};

const MAGIC: &[u8; 4] = b"CRG1";
const VERSION: u16 = 1;
const D_MODEL: usize = 48;
const N_HEADS: usize = 4;
const D_HEAD: usize = 12;
const HOPS: usize = 2;
const GATE_HIDDEN: usize = 40;
const XC_SEL_LEN: usize = 13;
const LN_EPS: f32 = 1e-5;
const M_BLK: usize = 48;
const FFN_CHUNK: usize = 36;
const QKV_CAP: usize = 64;

#[repr(C, align(32))]
struct AlignedUninit<const N: usize>([core::mem::MaybeUninit<f32>; N]);

impl<const N: usize> AlignedUninit<N> {
    #[inline(always)]
    fn uninit() -> Self {
        Self([core::mem::MaybeUninit::uninit(); N])
    }
    #[inline(always)]
    unsafe fn as_mut_slice(&mut self, len: usize) -> &mut [f32] {
        debug_assert!(len <= N);
        core::slice::from_raw_parts_mut(self.0.as_mut_ptr() as *mut f32, len)
    }
    #[inline(always)]
    fn as_mut_ptr(&mut self) -> *mut f32 {
        self.0.as_mut_ptr() as *mut f32
    }
}

/// 64-byte cache-line-aligned heap float slice so every 16-float weight panel row stays in one cache line.
struct AlignedF32 {
    ptr: core::ptr::NonNull<f32>,
    len: usize,
}

unsafe impl Send for AlignedF32 {}
unsafe impl Sync for AlignedF32 {}

impl AlignedF32 {
    #[inline(always)]
    fn layout(len: usize) -> std::alloc::Layout {
        std::alloc::Layout::from_size_align(len * core::mem::size_of::<f32>(), 64).expect("AlignedF32 layout")
    }
    fn zeros(len: usize) -> Self {
        if len == 0 {
            return Self { ptr: core::ptr::NonNull::dangling(), len: 0 };
        }
        let layout = Self::layout(len);
        let raw = unsafe { std::alloc::alloc_zeroed(layout) as *mut f32 };
        let ptr = core::ptr::NonNull::new(raw).unwrap_or_else(|| std::alloc::handle_alloc_error(layout));
        Self { ptr, len }
    }
}

impl Drop for AlignedF32 {
    fn drop(&mut self) {
        if self.len > 0 { unsafe { std::alloc::dealloc(self.ptr.as_ptr() as *mut u8, Self::layout(self.len)) }; }
    }
}

impl core::ops::Deref for AlignedF32 {
    type Target = [f32];
    #[inline(always)]
    fn deref(&self) -> &[f32] {
        unsafe { core::slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
    }
}

impl core::ops::DerefMut for AlignedF32 {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut [f32] {
        unsafe { core::slice::from_raw_parts_mut(self.ptr.as_ptr(), self.len) }
    }
}

#[inline(always)]
const fn pad8(n: usize) -> usize {
    (n + 7) & !7
}

#[inline(always)]
fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

#[inline]
fn silu_half_scalar(u: f32) -> f32 {
    let v = 2.0 * u;
    v / (1.0 + (-v).exp())
}

#[inline(always)]
fn pack_pair(bucket: u32, auth_id: u32) -> u64 {
    (u64::from(bucket) << 32) | u64::from(auth_id)
}

#[inline]
fn use_avx2(mode: SimdMode) -> bool {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        match mode {
            SimdMode::Scalar => false,
            SimdMode::Auto | SimdMode::Avx2 => {
                std::arch::is_x86_feature_detected!("avx2")
                    && std::arch::is_x86_feature_detected!("fma")
            }
        }
    }
    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    {
        let _ = mode;
        false
    }
}

// ---------------------------------------------------------------------------
// Weight Structures & CRG1 Binary Loader
// ---------------------------------------------------------------------------

struct PackedLinear {
    out_dim: usize,
    in_dim: usize,
    w_packed: AlignedF32, // [out_dim/16][in_dim][16] + optional [in_dim][8], 64B-aligned
    bias: Option<Vec<f32>>,
}

impl PackedLinear {
    fn pack(out_dim: usize, in_dim: usize, bias: Option<Vec<f32>>, get: impl Fn(usize, usize) -> f32) -> Self {
        debug_assert!(out_dim % 8 == 0);
        let mut w_packed = AlignedF32::zeros(out_dim * in_dim);
        let mut idx = 0usize;
        let n16 = out_dim / 16;
        for p in 0..n16 {
            let o0 = p * 16;
            for k in 0..in_dim { for j in 0..16 { w_packed[idx] = get(o0 + j, k); idx += 1; } }
        }
        if (out_dim & 8) != 0 {
            let o0 = n16 * 16;
            for k in 0..in_dim { for j in 0..8 { w_packed[idx] = get(o0 + j, k); idx += 1; } }
        }
        Self { out_dim, in_dim, w_packed, bias }
    }

    fn from_f32_rowmajor(out_dim: usize, in_dim: usize, w: &[f32], bias: Option<Vec<f32>>) -> Self {
        Self::pack(out_dim, in_dim, bias, |o, k| w[o * in_dim + k])
    }

    fn from_rowwise_i8(
        out_dim: usize,
        in_dim: usize,
        in_pad_src: usize,
        col_offset: usize,
        w_q: &[i8],
        scales: &[f32],
        bias: Option<Vec<f32>>,
    ) -> Self {
        Self::pack(out_dim, in_dim, bias, |o, k| f32::from(w_q[o * in_pad_src + col_offset + k]) * scales[o])
    }

    fn scale_half(&mut self) {
        for v in &mut *self.w_packed { *v *= 0.5; }
        if let Some(b) = &mut self.bias { for v in b { *v *= 0.5; } }
    }
}

/// `[in_dim, 48]` `k`-major weight table for exact zero-skipping fused projections (bias lives in `c_enc_hm`).
struct KMajor48 {
    w_km: AlignedF32, // [k * 48 + o], 64B-aligned
}

impl KMajor48 {
    fn from_rowwise_i8(
        in_dim: usize,
        in_pad_src: usize,
        w_q: &[i8],
        scales: &[f32],
    ) -> Self {
        let mut w_km = AlignedF32::zeros(in_dim * D_MODEL);
        for o in 0..D_MODEL {
            let sc = scales[o];
            let src = &w_q[o * in_pad_src..o * in_pad_src + in_dim];
            for k in 0..in_dim {
                w_km[k * D_MODEL + o] = f32::from(src[k]) * sc;
            }
        }
        Self { w_km }
    }
}

struct LayerNorm {
    weight: Vec<f32>,
    bias: Vec<f32>,
}

impl LayerNorm {
    fn scale_half(&mut self) {
        for v in &mut self.weight { *v *= 0.5; }
        for v in &mut self.bias { *v *= 0.5; }
    }
}

struct F32Head {
    in_pad: usize,
    weight: Vec<f32>,
    bias: f32,
}

struct SetAttnWeights {
    ln1: LayerNorm,
    qkv: PackedLinear,
    proj: PackedLinear,
    /// Pre-multiplied `W_proj @ W_v` (`48 -> 48`) for exact `k == 1` bypass (skips Q, K, attn, proj!).
    w_ov: PackedLinear,
    ln2: LayerNorm,
    ff1: PackedLinear,
    ff2: PackedLinear,
}

/// Loaded `CRG1` quantized graph-resolution weights (~61 KiB on disk).
pub struct CiteResWeights {
    xc_sel_cols: [usize; XC_SEL_LEN],
    temp_k: [f32; 3],
    gate_kf: [[[f32; 2]; 9]; 2],
    kind_emb: [[f32; 4]; 3],
    form_emb: [[f32; 6]; 9],
    m_enc_0: PackedLinear,
    m_enc_ln0: LayerNorm,
    m_enc_1: PackedLinear,
    m_enc_ln1: LayerNorm,
    c_enc_xc: KMajor48,
    c_enc_hm: PackedLinear,
    c_enc_ln0: LayerNorm,
    block1: SetAttnWeights,
    rank_head1: F32Head,
    g_proj_0: PackedLinear,
    g_proj_ln: LayerNorm,
    block2: SetAttnWeights,
    rank_head2: F32Head,
    gate_pre: F32Head,
    gate_mlp_0: PackedLinear,
    gate_mlp_ln: LayerNorm,
    gate_mlp_out: F32Head,
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], &'static str> {
        let end = self.pos.checked_add(n).ok_or("CRG1 offset overflow")?;
        if end > self.buf.len() {
            return Err("CRG1 truncated weight payload");
        }
        let s = &self.buf[self.pos..end];
        self.pos = end;
        Ok(s)
    }
    fn u16_le(&mut self) -> Result<u16, &'static str> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    fn f32_le(&mut self) -> Result<f32, &'static str> {
        let b = self.take(4)?;
        Ok(f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn f32_vec(&mut self, n: usize) -> Result<Vec<f32>, &'static str> {
        let raw = self.take(n * 4)?;
        Ok(raw.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect())
    }
    fn i8_vec(&mut self, n: usize) -> Result<Vec<i8>, &'static str> {
        Ok(self.take(n)?.iter().map(|&b| b as i8).collect())
    }
    fn packed_linear(&mut self, out_dim: usize, in_dim: usize, has_bias: bool) -> Result<PackedLinear, &'static str> {
        let in_pad = pad8(in_dim);
        let w_q = self.i8_vec(out_dim * in_pad)?;
        let scales = self.f32_vec(out_dim)?;
        let bias = if has_bias { Some(self.f32_vec(out_dim)?) } else { None };
        Ok(PackedLinear::from_rowwise_i8(out_dim, in_dim, in_pad, 0, &w_q, &scales, bias))
    }
    fn split_c_enc(&mut self) -> Result<(KMajor48, PackedLinear), &'static str> {
        let in_pad = pad8(RESIDUAL_C_FEATS + D_MODEL);
        let w_q = self.i8_vec(D_MODEL * in_pad)?;
        let scales = self.f32_vec(D_MODEL)?;
        let bias = self.f32_vec(D_MODEL)?;
        let xc = KMajor48::from_rowwise_i8(RESIDUAL_C_FEATS, in_pad, &w_q, &scales);
        let hm = PackedLinear::from_rowwise_i8(D_MODEL, D_MODEL, in_pad, RESIDUAL_C_FEATS, &w_q, &scales, Some(bias));
        Ok((xc, hm))
    }
    fn layernorm(&mut self, dim: usize) -> Result<LayerNorm, &'static str> {
        Ok(LayerNorm { weight: self.f32_vec(dim)?, bias: self.f32_vec(dim)? })
    }
    fn f32_head(&mut self, in_dim: usize) -> Result<F32Head, &'static str> {
        let in_pad = pad8(in_dim);
        Ok(F32Head { in_pad, weight: self.f32_vec(in_pad)?, bias: self.f32_le()? })
    }
    fn set_attn(&mut self) -> Result<SetAttnWeights, &'static str> {
        let ln1 = self.layernorm(D_MODEL)?;
        let qkv_pad = pad8(D_MODEL);
        let qkv_q = self.i8_vec(3 * D_MODEL * qkv_pad)?;
        let mut qkv_s = self.f32_vec(3 * D_MODEL)?;
        // Fold attention scale * log2(e) directly into W_q rows once at load time!
        let q_scale_log2e = (D_HEAD as f32).sqrt().recip() * core::f32::consts::LOG2_E;
        for s in &mut qkv_s[..D_MODEL] {
            *s *= q_scale_log2e;
        }
        let qkv = PackedLinear::from_rowwise_i8(3 * D_MODEL, D_MODEL, qkv_pad, 0, &qkv_q, &qkv_s, None);

        let proj_pad = pad8(D_MODEL);
        let proj_q = self.i8_vec(D_MODEL * proj_pad)?;
        let proj_s = self.f32_vec(D_MODEL)?;
        let proj = PackedLinear::from_rowwise_i8(D_MODEL, D_MODEL, proj_pad, 0, &proj_q, &proj_s, None);

        // Pre-multiply W_ov[o, i] = sum_m W_proj[o, m] * W_v[m, i] for exact k == 1 fast path
        let mut w_ov_rm = vec![0.0f32; D_MODEL * D_MODEL];
        for o in 0..D_MODEL {
            let sp = proj_s[o];
            let pr = &proj_q[o * proj_pad..o * proj_pad + D_MODEL];
            for m in 0..D_MODEL {
                let pv = f32::from(pr[m]) * sp;
                let vm_row = 2 * D_MODEL + m;
                let sv = qkv_s[vm_row];
                let vr = &qkv_q[vm_row * qkv_pad..vm_row * qkv_pad + D_MODEL];
                let ps = pv * sv;
                for i in 0..D_MODEL {
                    w_ov_rm[o * D_MODEL + i] += ps * f32::from(vr[i]);
                }
            }
        }
        let w_ov = PackedLinear::from_f32_rowmajor(D_MODEL, D_MODEL, &w_ov_rm, None);

        let ln2 = self.layernorm(D_MODEL)?;
        let mut ff1 = self.packed_linear(2 * D_MODEL, D_MODEL, true)?;
        ff1.scale_half();
        let ff2 = self.packed_linear(D_MODEL, 2 * D_MODEL, true)?;
        Ok(SetAttnWeights { ln1, qkv, proj, w_ov, ln2, ff1, ff2 })
    }
}

impl CiteResWeights {
    /// Parse a `CRG1` binary weight blob and pack weights for cache-optimal SIMD execution.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, &'static str> {
        let mut r = Reader { buf: bytes, pos: 0 };
        if r.take(4)? != MAGIC { return Err("invalid CRG1 magic"); }
        let ver = r.u16_le()?;
        let d = r.u16_le()? as usize;
        let nh = r.u16_le()? as usize;
        let hops = r.u16_le()? as usize;
        let fm = r.u16_le()? as usize;
        let fc = r.u16_le()? as usize;
        let gh = r.u16_le()? as usize;
        if ver != VERSION || d != D_MODEL || nh != N_HEADS || hops != HOPS
            || fm != RESIDUAL_M_FEATS || fc != RESIDUAL_C_FEATS || gh != GATE_HIDDEN
        {
            return Err("unsupported CRG1 header dimensions");
        }
        let mut xc_sel_cols = [0usize; XC_SEL_LEN];
        for (i, &c) in r.take(XC_SEL_LEN)?.iter().enumerate() {
            if (c as usize) >= RESIDUAL_C_FEATS { return Err("CRG1 xc_sel column out of range"); }
            xc_sel_cols[i] = c as usize;
        }
        let _reserved = r.take(1)?;

        let mut temp_k = [1.0f32; 3];
        for t in &mut temp_k { *t = r.f32_le()?.recip(); }
        let mut gate_kf = [[[1.0f32, 0.0f32]; 9]; 2];
        for k in 0..2 {
            for fb in 0..9 {
                gate_kf[k][fb] = [r.f32_le()?, r.f32_le()?];
            }
        }
        let mut kind_emb = [[0.0f32; 4]; 3];
        for row in &mut kind_emb { for v in row.iter_mut() { *v = r.f32_le()?; } }
        let mut form_emb = [[0.0f32; 6]; 9];
        for row in &mut form_emb { for v in row.iter_mut() { *v = r.f32_le()?; } }

        let m_enc_0 = r.packed_linear(D_MODEL, RESIDUAL_M_FEATS + 10, true)?;
        let mut m_enc_ln0 = r.layernorm(D_MODEL)?;
        m_enc_ln0.scale_half();
        let m_enc_1 = r.packed_linear(D_MODEL, D_MODEL, true)?;
        let mut m_enc_ln1 = r.layernorm(D_MODEL)?;
        m_enc_ln1.scale_half();
        let (c_enc_xc, c_enc_hm) = r.split_c_enc()?;
        let mut c_enc_ln0 = r.layernorm(D_MODEL)?;
        c_enc_ln0.scale_half();
        let block1 = r.set_attn()?;
        let rank_head1 = r.f32_head(D_MODEL)?;
        let g_proj_0 = r.packed_linear(D_MODEL, 10, true)?;
        let mut g_proj_ln = r.layernorm(D_MODEL)?;
        g_proj_ln.scale_half();
        let block2 = r.set_attn()?;
        let rank_head2 = r.f32_head(D_MODEL)?;
        let gate_pre = r.f32_head(D_MODEL + D_MODEL + 20 + 10)?;
        let gate_mlp_0 = r.packed_linear(GATE_HIDDEN, D_MODEL + D_MODEL + 20 + 2 + 10, true)?;
        let mut gate_mlp_ln = r.layernorm(GATE_HIDDEN)?;
        gate_mlp_ln.scale_half();
        let gate_mlp_out = r.f32_head(GATE_HIDDEN)?;

        if r.pos != bytes.len() { return Err("CRG1 trailing bytes after payload"); }
        Ok(Self {
            xc_sel_cols, temp_k, gate_kf, kind_emb, form_emb,
            m_enc_0, m_enc_ln0, m_enc_1, m_enc_ln1,
            c_enc_xc, c_enc_hm, c_enc_ln0,
            block1, rank_head1, g_proj_0, g_proj_ln,
            block2, rank_head2, gate_pre, gate_mlp_0, gate_mlp_ln, gate_mlp_out,
        })
    }

    /// Embedded default weights (parsed once on first use).
    #[cfg(feature = "residual-model")]
    pub fn embedded() -> &'static Self {
        static WEIGHTS: std::sync::OnceLock<CiteResWeights> = std::sync::OnceLock::new();
        WEIGHTS.get_or_init(|| {
            Self::from_bytes(include_bytes!("res_weights.bin"))
                .expect("embedded CRG1 residual weights must be valid")
        })
    }
}

// ---------------------------------------------------------------------------
// Inference Output & Reusable Scratch Arena
// ---------------------------------------------------------------------------

/// Calibrated inference score for one [`ResidualSlot`].
#[derive(Clone, Copy, Debug, Default)]
pub struct SlotPrediction {
    pub slot_id: u32,
    pub best_cand: Option<u16>,
    pub p_best: f32,
    pub margin: f32,
    pub z_gate: f32,
}

/// Stage timing breakdown for profiling `score_doc`.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default)]
pub struct KernelProfile {
    pub m_enc: f64,
    pub c_enc: f64,
    pub b1_gemm: f64,
    pub b1_attn: f64,
    pub pool_init: f64,
    pub graph_loo: f64,
    pub g_proj: f64,
    pub b2_gemm: f64,
    pub b2_attn: f64,
    pub pool_gate: f64,
}

/// Reusable zero-steady-state-allocation workspace for residual graph inference.
#[derive(Default)]
pub struct ResKernelScratch {
    /// Original slot indices ordered by `k` bucket (`k=1`, `k=2`, `3..=8`, `9..=16`, `>16`).
    order: Vec<u32>,
    /// Packed candidate ranges aligned with `order` (`[0..m1]` are all `k==1`).
    slot_ranges: Vec<(usize, usize)>,
    m1_end: usize,
    id_e: Vec<f32>,
    hm: Vec<f32>,
    hm_tmp: Vec<f32>,
    xc_sel_pad: Vec<f32>, // [M, 16] contiguous summary columns (0..13 used, 13..16 zero)
    auth_ids: Vec<u32>,   // [M] contiguous cand.auth_id packed during c_enc for graph_loo
    h1: Vec<f32>,
    h_cur: Vec<f32>,
    g_in: Vec<f32>,
    s1: Vec<f32>,
    sr: Vec<f32>,
    p_rank: Vec<f32>,
    p_g: Vec<f32>,
    z_g: Vec<f32>,
    gate_in: Vec<f32>,
    g_idx: Vec<[u16; 8]>,
    g_idx_wide: Vec<[u32; 8]>,
    g_n_pairs: [usize; 6],
    para_dense: Vec<u32>,
    term_dense: Vec<u32>,
    n_paras_dense: usize,
    n_terms_dense: usize,
    sent_cnt_vec: Vec<u32>,
    note_cnt_map: FxMap<u32, u32>,
    quote_cnt_map: FxMap<u32, u32>,
    run_cnt_map: FxMap<u32, u32>,
    sent_map: FxMap<u64, u32>,
    para_map: FxMap<u64, u32>,
    note_map: FxMap<u64, u32>,
    quote_map: FxMap<u64, u32>,
    term_map: FxMap<u64, u32>,
    run_map: FxMap<u64, u32>,
    para_id_map: Vec<u32>,
    term_id_map: Vec<u32>,
    g_tab: Vec<f32>,
    doc_tot: Vec<f32>,
    para_slot_tot: Vec<f32>,
    para_cnt: Vec<u32>,
    term_slot_tot: Vec<f32>,
    term_cnt: Vec<u32>,
    pub preds: Vec<SlotPrediction>,
}

impl ResKernelScratch {
    pub fn new() -> Self {
        Self::default()
    }
}

// ---------------------------------------------------------------------------
// Scalar Reference Kernels (Portable Fallback)
// ---------------------------------------------------------------------------

fn linear_scalar(x: &[f32], rows: usize, w: &PackedLinear, y: &mut [f32], accumulate: bool, apply_silu: bool) {
    let (k_dim, out_dim) = (w.in_dim, w.out_dim);
    let n16 = out_dim / 16;
    let bias = w.bias.as_deref();
    macro_rules! panel_step {
        ($xr:expr, $yr:expr, $o0:expr, $panel:expr, $w_n:expr) => {{
            let mut acc = [0.0f32; $w_n];
            if accumulate { acc.copy_from_slice(&$yr[$o0..$o0 + $w_n]); }
            if let Some(b) = bias { for j in 0..$w_n { acc[j] += b[$o0 + j]; } }
            for k in 0..k_dim {
                let xv = $xr[k];
                let wp = &$panel[k * $w_n..(k + 1) * $w_n];
                for j in 0..$w_n { acc[j] += xv * wp[j]; }
            }
            if apply_silu { for v in &mut acc { *v = silu_half_scalar(*v); } }
            $yr[$o0..$o0 + $w_n].copy_from_slice(&acc);
        }};
    }
    for t in 0..rows {
        let xr = &x[t * k_dim..(t + 1) * k_dim];
        let yr = &mut y[t * out_dim..(t + 1) * out_dim];
        for p in 0..n16 {
            panel_step!(xr, yr, p * 16, &w.w_packed[p * k_dim * 16..(p + 1) * k_dim * 16], 16);
        }
        if (out_dim & 8) != 0 {
            panel_step!(xr, yr, n16 * 16, &w.w_packed[n16 * k_dim * 16..], 8);
        }
    }
}

fn layernorm_scalar(x: &[f32], rows: usize, ln: &LayerNorm, y: &mut [f32], apply_silu: bool, add_res: Option<&[f32]>) {
    let dim = ln.weight.len();
    let inv_d = 1.0 / (dim as f32);
    for t in 0..rows {
        let off = t * dim;
        let xr = &x[off..off + dim];
        let yr = &mut y[off..off + dim];
        let mean = xr.iter().copied().sum::<f32>() * inv_d;
        let var = xr.iter().map(|&v| { let d = v - mean; d * d }).sum::<f32>() * inv_d;
        let inv_std = (var + LN_EPS).sqrt().recip();
        for i in 0..dim {
            let mut v = (xr[i] - mean) * inv_std * ln.weight[i] + ln.bias[i];
            if apply_silu { v = silu_half_scalar(v); }
            if let Some(res) = add_res { v += res[off + i]; }
            yr[i] = v;
        }
    }
}

fn sparse_km48_ln_silu_scalar(
    x: &[f32],
    w: &KMajor48,
    ln: &LayerNorm,
    base: &[f32],
    out: &mut [f32],
) {
    let mut acc = [0.0f32; D_MODEL];
    acc.copy_from_slice(base);
    for (k, &xv) in x.iter().enumerate() {
        if xv != 0.0 {
            let wk = &w.w_km[k * D_MODEL..(k + 1) * D_MODEL];
            for o in 0..D_MODEL { acc[o] += xv * wk[o]; }
        }
    }
    layernorm_scalar(&acc, 1, ln, out, true, None);
}

fn f32_head_scalar(x: &[f32], rows: usize, head: &F32Head, y: &mut [f32], accumulate: bool) {
    let kp = head.in_pad;
    for t in 0..rows {
        let xr = &x[t * kp..(t + 1) * kp];
        let mut acc = 0.0f32;
        for k in 0..kp { acc += xr[k] * head.weight[k]; }
        let v = acc + head.bias;
        if accumulate { y[t] += v; } else { y[t] = v; }
    }
}

fn set_attention_scalar(qkv: &[f32], slot_ranges: &[(usize, usize)], shift: usize, out: &mut [f32]) {
    let mut scores_stack = [0.0f32; 32];
    let mut scores_heap = Vec::new();
    for &(cs_raw, ce_raw) in slot_ranges {
        let (cs, ce) = (cs_raw - shift, ce_raw - shift);
        let k = ce - cs;
        if k <= 1 {
            if k == 1 {
                out[cs * D_MODEL..(cs + 1) * D_MODEL].copy_from_slice(&qkv[cs * 144 + 96..cs * 144 + 144]);
            }
            continue;
        }
        let scores: &mut [f32] = if k <= 32 { &mut scores_stack[..k] } else { scores_heap.resize(k, 0.0); &mut scores_heap[..k] };
        for h in 0..N_HEADS {
            let (q_off, k_off, v_off) = (h * D_HEAD, D_MODEL + h * D_HEAD, 2 * D_MODEL + h * D_HEAD);
            for a in 0..k {
                let qa = &qkv[(cs + a) * 144 + q_off..(cs + a) * 144 + q_off + D_HEAD];
                let mut mx = f32::NEG_INFINITY;
                for b in 0..k {
                    let kb = &qkv[(cs + b) * 144 + k_off..(cs + b) * 144 + k_off + D_HEAD];
                    let mut dot = 0.0f32;
                    for d in 0..D_HEAD { dot += qa[d] * kb[d]; }
                    scores[b] = dot;
                    if dot > mx { mx = dot; }
                }
                let mut denom = 0.0f32;
                for s in scores.iter_mut() { let e = (*s - mx).exp2(); *s = e; denom += e; }
                let inv_den = denom.recip();
                let dst = &mut out[(cs + a) * D_MODEL + q_off..(cs + a) * D_MODEL + q_off + D_HEAD];
                dst.fill(0.0);
                for b in 0..k {
                    let w = scores[b] * inv_den;
                    let vb = &qkv[(cs + b) * 144 + v_off..(cs + b) * 144 + v_off + D_HEAD];
                    for d in 0..D_HEAD { dst[d] += w * vb[d]; }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// High-Throughput AVX2 + FMA Kernels
// ---------------------------------------------------------------------------

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
mod avx2 {
    #[cfg(target_arch = "x86")]
    use std::arch::x86::*;
    #[cfg(target_arch = "x86_64")]
    use std::arch::x86_64::*;

    use super::{AlignedUninit, F32Head, KMajor48, LayerNorm, PackedLinear, SetAttnWeights, D_HEAD, D_MODEL, FFN_CHUNK, LN_EPS, M_BLK, N_HEADS};

    const LOG2E: f32 = core::f32::consts::LOG2_E;
    const TAIL_MASK8: [[i32; 8]; 9] = [
        [0, 0, 0, 0, 0, 0, 0, 0],
        [-1, 0, 0, 0, 0, 0, 0, 0],
        [-1, -1, 0, 0, 0, 0, 0, 0],
        [-1, -1, -1, 0, 0, 0, 0, 0],
        [-1, -1, -1, -1, 0, 0, 0, 0],
        [-1, -1, -1, -1, -1, 0, 0, 0],
        [-1, -1, -1, -1, -1, -1, 0, 0],
        [-1, -1, -1, -1, -1, -1, -1, 0],
        [-1, -1, -1, -1, -1, -1, -1, -1],
    ];

    /// Fast full-accuracy `2^t` via round-to-nearest + degree-5 minimax polynomial on `[-0.5, 0.5]`.
    /// Max relative error `< 1.1e-7`.
    #[inline]
    #[target_feature(enable = "avx2,fma")]
    unsafe fn exp2_tail_avx2(src: *const f32, rem: usize, mx1: f32, vmx: __m256, vsc: __m256) -> (__m256, __m256) {
        let mut tmp = [mx1; 8];
        for j in 0..rem { tmp[j] = *src.add(j); }
        let mask = _mm256_castsi256_ps(_mm256_loadu_si256(TAIL_MASK8[rem].as_ptr() as *const __m256i));
        let dx = _mm256_sub_ps(_mm256_loadu_ps(tmp.as_ptr()), vmx);
        (_mm256_and_ps(exp2_nonpos_ps_avx2(_mm256_mul_ps(dx, vsc)), mask), dx)
    }

    /// Fast full-accuracy `2^t` for `t <= 0.0` (omits upper `min(127.0)` clamp for softmax callers).
    #[inline]
    #[target_feature(enable = "avx2,fma")]
    unsafe fn exp2_nonpos_ps_avx2(t: __m256) -> __m256 {
        let tc = _mm256_max_ps(t, _mm256_set1_ps(-126.0));
        let n = _mm256_round_ps(tc, _MM_FROUND_TO_NEAREST_INT | _MM_FROUND_NO_EXC);
        let f = _mm256_sub_ps(tc, n);
        let f2 = _mm256_mul_ps(f, f);

        let p01 = _mm256_fmadd_ps(_mm256_set1_ps(0.693147207_f32), f, _mm256_set1_ps(1.000000075_f32));
        let p23 = _mm256_fmadd_ps(_mm256_set1_ps(0.055503272_f32), f, _mm256_set1_ps(0.240221074_f32));
        let p45 = _mm256_fmadd_ps(_mm256_set1_ps(0.001340043_f32), f, _mm256_set1_ps(0.009676037_f32));
        let p = _mm256_fmadd_ps(_mm256_fmadd_ps(p45, f2, p23), f2, p01);

        let ni = _mm256_cvtps_epi32(n);
        let pow2 = _mm256_castsi256_ps(_mm256_slli_epi32(_mm256_add_epi32(ni, _mm256_set1_epi32(127)), 23));
        _mm256_mul_ps(p, pow2)
    }

    /// Fast full-accuracy `2^t` via round-to-nearest + degree-5 minimax polynomial on `[-0.5, 0.5]`.
    /// Max relative error `< 1.1e-7`.
    #[inline]
    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn exp2_ps_avx2(t: __m256) -> __m256 {
        exp2_nonpos_ps_avx2(_mm256_min_ps(t, _mm256_set1_ps(127.0)))
    }

    #[cfg(test)]
    #[inline]
    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn exp_ps_avx2(x: __m256) -> __m256 {
        exp2_ps_avx2(_mm256_mul_ps(x, _mm256_set1_ps(LOG2E)))
    }

    /// Full-precision branchless `ln(1 + x)` for `x >= 0.0` (exact `0.0` at `x == 0.0`).
    /// Range-reduces `1 + x = m * 2^e` with `m in [sqrt(0.5), sqrt(2)]` and evaluates degree-7
    /// minimax Estrin polynomial in `t = m - 1` (zero division, zero blend, `max_abs < 5e-7`).
    #[inline]
    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn ln1p_ps_avx2(x: __m256) -> __m256 {
        let xp = _mm256_max_ps(x, _mm256_setzero_ps());
        let one = _mm256_set1_ps(1.0_f32);
        let y = _mm256_add_ps(xp, one);
        let yi = _mm256_add_epi32(_mm256_castps_si256(y), _mm256_set1_epi32(0x004a_fb0d));
        let e = _mm256_sub_epi32(_mm256_srli_epi32(yi, 23), _mm256_set1_epi32(127));
        let m = _mm256_castsi256_ps(_mm256_add_epi32(
            _mm256_and_si256(yi, _mm256_set1_epi32(0x007f_ffff)),
            _mm256_set1_epi32(0x3f35_04f3),
        ));
        let t = _mm256_sub_ps(m, one);
        let t2 = _mm256_mul_ps(t, t);
        let t4 = _mm256_mul_ps(t2, t2);
        let p01 = _mm256_fmadd_ps(_mm256_set1_ps(-0.50001144_f32), t, _mm256_set1_ps(1.0000010_f32));
        let p23 = _mm256_fmadd_ps(_mm256_set1_ps(-0.2490829_f32), t, _mm256_set1_ps(0.33314675_f32));
        let p45 = _mm256_fmadd_ps(_mm256_set1_ps(-0.18680751_f32), t, _mm256_set1_ps(0.2049176_f32));
        let lo = _mm256_fmadd_ps(p23, t2, p01);
        let hi = _mm256_fmadd_ps(_mm256_set1_ps(0.11931054_f32), t2, p45);
        let ln_m = _mm256_mul_ps(t, _mm256_fmadd_ps(hi, t4, lo));
        _mm256_fmadd_ps(_mm256_cvtepi32_ps(e), _mm256_set1_ps(core::f32::consts::LN_2), ln_m)
    }

    /// Vectorized `ln1p` across `m * 10` graph features with column-8 `*= 0.25` fused in registers.
    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn ln1p_g_in_inplace_avx2(buf: &mut [f32]) {
        let n = buf.len();
        debug_assert!(n % 10 == 0);
        let p = buf.as_mut_ptr();
        let mut i = 0usize;
        while i + 40 <= n {
            _mm256_storeu_ps(p.add(i), ln1p_ps_avx2(_mm256_loadu_ps(p.add(i))));
            _mm256_storeu_ps(p.add(i + 8), _mm256_mul_ps(ln1p_ps_avx2(_mm256_loadu_ps(p.add(i + 8))), _mm256_setr_ps(0.25, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0)));
            _mm256_storeu_ps(p.add(i + 16), _mm256_mul_ps(ln1p_ps_avx2(_mm256_loadu_ps(p.add(i + 16))), _mm256_setr_ps(1.0, 1.0, 0.25, 1.0, 1.0, 1.0, 1.0, 1.0)));
            _mm256_storeu_ps(p.add(i + 24), _mm256_mul_ps(ln1p_ps_avx2(_mm256_loadu_ps(p.add(i + 24))), _mm256_setr_ps(1.0, 1.0, 1.0, 1.0, 0.25, 1.0, 1.0, 1.0)));
            _mm256_storeu_ps(p.add(i + 32), _mm256_mul_ps(ln1p_ps_avx2(_mm256_loadu_ps(p.add(i + 32))), _mm256_setr_ps(1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 0.25, 1.0)));
            i += 40;
        }
        while i < n {
            let mut tmp = [0.0f32; 16];
            let rem = (n - i).min(10);
            for j in 0..rem { tmp[j] = *p.add(i + j); }
            let v0 = ln1p_ps_avx2(_mm256_loadu_ps(tmp.as_ptr()));
            let v1 = ln1p_ps_avx2(_mm256_loadu_ps(tmp.as_ptr().add(8)));
            _mm256_storeu_ps(tmp.as_mut_ptr(), v0);
            _mm256_storeu_ps(tmp.as_mut_ptr().add(8), v1);
            tmp[8] *= 0.25;
            for j in 0..rem { *p.add(i + j) = tmp[j]; }
            i += rem;
        }
    }

    #[inline]
    #[target_feature(enable = "avx2,fma")]
    unsafe fn rcp_nr_avx2(d: __m256) -> __m256 {
        let r = _mm256_rcp_ps(d);
        _mm256_mul_ps(r, _mm256_fnmadd_ps(d, r, _mm256_set1_ps(2.0)))
    }

    #[inline]
    #[target_feature(enable = "avx2,fma")]
    unsafe fn rsqrt_nr_bcast_avx2(x: f32) -> __m256 {
        let vx = _mm_set_ss(x);
        let r = _mm_rsqrt_ss(vx);
        let r2 = _mm_mul_ss(r, r);
        let nr = _mm_mul_ss(r, _mm_fnmadd_ss(_mm_mul_ss(_mm_set_ss(0.5), vx), r2, _mm_set_ss(1.5)));
        _mm256_set1_ps(_mm_cvtss_f32(nr))
    }

    /// Pure-FP32 minimax `[3/3]` (in `u^2`) rational `tanh` SiLU taking pre-halved input `u = 0.5 * v`
    /// (`0.5` is folded at weight-load time into all SiLU producers).
    /// Max abs error `< 1.6e-5` across `[-80, 80]` (2 fewer FMAs & 2 fewer consts than `[4/4]`).
    #[inline]
    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn silu_ps_avx2(u_raw: __m256) -> __m256 {
        let u = _mm256_max_ps(u_raw, _mm256_set1_ps(-7.5_f32));
        let uc = _mm256_min_ps(u, _mm256_set1_ps(7.5_f32));
        let u2 = _mm256_mul_ps(uc, uc);
        let u4 = _mm256_mul_ps(u2, u2);
        let p01 = _mm256_fmadd_ps(_mm256_set1_ps(0.1214331_f32), u2, _mm256_set1_ps(0.9999615_f32));
        let p23 = _mm256_fmadd_ps(_mm256_set1_ps(3.399151e-6_f32), u2, _mm256_set1_ps(0.0021482033_f32));
        let q01 = _mm256_fmadd_ps(_mm256_set1_ps(0.45468822_f32), u2, _mm256_set1_ps(1.0_f32));
        let q23 = _mm256_fmadd_ps(_mm256_set1_ps(0.00012924218_f32), u2, _mm256_set1_ps(0.02043763_f32));
        let p = _mm256_fmadd_ps(p23, u4, p01);
        let q = _mm256_fmadd_ps(q23, u4, q01);
        let th = _mm256_mul_ps(_mm256_mul_ps(uc, p), rcp_nr_avx2(q));
        _mm256_fmadd_ps(u, th, u)
    }

    #[inline]
    #[target_feature(enable = "avx2")]
    unsafe fn hsum_ps_avx2(v: __m256) -> f32 {
        let s4 = _mm_add_ps(_mm256_castps256_ps128(v), _mm256_extractf128_ps(v, 1));
        let shuf = _mm_movehdup_ps(s4);
        let s2 = _mm_add_ps(s4, shuf);
        _mm_cvtss_f32(_mm_add_ss(s2, _mm_movehl_ps(shuf, s2)))
    }

    #[inline]
    #[target_feature(enable = "avx2")]
    unsafe fn hmax_bcast_avx2(v: __m256) -> __m256 {
        let m1 = _mm256_max_ps(v, _mm256_permute2f128_ps(v, v, 1));
        let m2 = _mm256_max_ps(m1, _mm256_shuffle_ps(m1, m1, 0b01_00_11_10));
        _mm256_max_ps(m2, _mm256_shuffle_ps(m2, m2, 0b10_11_00_01))
    }

    #[inline]
    #[target_feature(enable = "avx2")]
    unsafe fn hsum_bcast_avx2(v: __m256) -> __m256 {
        let s1 = _mm256_add_ps(v, _mm256_permute2f128_ps(v, v, 1));
        let s2 = _mm256_add_ps(s1, _mm256_shuffle_ps(s1, s1, 0b01_00_11_10));
        _mm256_add_ps(s2, _mm256_shuffle_ps(s2, s2, 0b10_11_00_01))
    }

    #[inline]
    #[target_feature(enable = "avx2")]
    unsafe fn hsum4_avx2(v0: __m256, v1: __m256, v2: __m256, v3: __m256) -> __m128 {
        let s0123 = _mm256_hadd_ps(_mm256_hadd_ps(v0, v1), _mm256_hadd_ps(v2, v3));
        _mm_add_ps(_mm256_castps256_ps128(s0123), _mm256_extractf128_ps(s0123, 1))
    }

    /// Normalize 6 YMM lanes (dim 48), loading `wp`/`bp` on demand.
    macro_rules! ln48_store {
        ($c0:expr, $c1:expr, $c2:expr, $c3:expr, $c4:expr, $c5:expr, $wp:expr, $bp:expr, $out:expr) => {{
            const INV48: f32 = 1.0 / 48.0;
            let s = _mm256_add_ps(_mm256_add_ps(_mm256_add_ps($c0, $c1), _mm256_add_ps($c2, $c3)), _mm256_add_ps($c4, $c5));
            let vm = _mm256_set1_ps(hsum_ps_avx2(s) * INV48);
            let (d0, d1, d2, d3, d4, d5) = (
                _mm256_sub_ps($c0, vm), _mm256_sub_ps($c1, vm), _mm256_sub_ps($c2, vm),
                _mm256_sub_ps($c3, vm), _mm256_sub_ps($c4, vm), _mm256_sub_ps($c5, vm),
            );
            let q0 = _mm256_fmadd_ps(d1, d1, _mm256_mul_ps(d0, d0));
            let q1 = _mm256_fmadd_ps(d3, d3, _mm256_mul_ps(d2, d2));
            let q2 = _mm256_fmadd_ps(d5, d5, _mm256_mul_ps(d4, d4));
            let vv = _mm256_add_ps(_mm256_add_ps(q0, q1), q2);
            let vi = rsqrt_nr_bcast_avx2(hsum_ps_avx2(vv) * INV48 + LN_EPS);
            let (w_p, b_p, out_p): (*const f32, *const f32, *mut f32) = ($wp, $bp, $out);
            macro_rules! emit { ($d:expr, $off:expr) => {
                _mm256_storeu_ps(out_p.add($off), _mm256_fmadd_ps(_mm256_mul_ps($d, vi), _mm256_loadu_ps(w_p.add($off)), _mm256_loadu_ps(b_p.add($off))));
            }; }
            emit!(d0, 0); emit!(d1, 8); emit!(d2, 16); emit!(d3, 24); emit!(d4, 32); emit!(d5, 40);
        }};
    }

    /// 1-to-6-row x 16-col packed micro-kernel step (single generic `@impl` arm).
    macro_rules! gemm_tile16 {
        ($x_ptr:expr, $y_ptr:expr, $k_dim:expr, $out_dim:expr, $o:expr, $panel_base:expr,
         $b0:expr, $b1:expr, $has_b:expr, $acc:expr, [$($r:tt),+]) => {{
            let mut wp = $panel_base;
            let _ = &mut wp;
            gemm_tile16!(@rows $x_ptr, $y_ptr, $k_dim, $out_dim, $o, wp, $b0, $b1, $has_b, $acc, [$($r),+])
        }};
        (@impl $x:expr, $y:expr, $kd:expr, $od:expr, $o:expr, $wp:expr, $b0:expr, $b1:expr, $hb:expr, $acc:expr, [$(($r:expr, $xr:ident, $yr:ident, $c0:ident, $c1:ident)),+]) => {{
            $(let ($xr, $yr) = ($x.add($r * $kd), $y.add($r * $od));)+
            $(let (mut $c0, mut $c1) = if $acc {
                let (mut a0, mut a1) = (_mm256_loadu_ps($yr.add($o)), _mm256_loadu_ps($yr.add($o + 8)));
                if $hb { a0 = _mm256_add_ps(a0, $b0); a1 = _mm256_add_ps(a1, $b1); }
                (a0, a1)
            } else { ($b0, $b1) };)+
            for k in 0..$kd {
                let (w0, w1) = (_mm256_load_ps($wp), _mm256_load_ps($wp.add(8)));
                $wp = $wp.add(16);
                $(let v = _mm256_broadcast_ss(&*$xr.add(k)); $c0 = _mm256_fmadd_ps(v, w0, $c0); $c1 = _mm256_fmadd_ps(v, w1, $c1);)+
            }
            $(_mm256_storeu_ps($yr.add($o), $c0); _mm256_storeu_ps($yr.add($o + 8), $c1);)+
        }};
        (@rows $x:expr, $y:expr, $kd:expr, $od:expr, $o:expr, $wp:expr, $b0:expr, $b1:expr, $hb:expr, $acc:expr, [0,1,2,3,4,5]) => {
            gemm_tile16!(@impl $x, $y, $kd, $od, $o, $wp, $b0, $b1, $hb, $acc, [(0,x0,y0,c00,c01),(1,x1,y1,c10,c11),(2,x2,y2,c20,c21),(3,x3,y3,c30,c31),(4,x4,y4,c40,c41),(5,x5,y5,c50,c51)])
        };
        (@rows $x:expr, $y:expr, $kd:expr, $od:expr, $o:expr, $wp:expr, $b0:expr, $b1:expr, $hb:expr, $acc:expr, [0,1,2,3,4]) => {
            gemm_tile16!(@impl $x, $y, $kd, $od, $o, $wp, $b0, $b1, $hb, $acc, [(0,x0,y0,c00,c01),(1,x1,y1,c10,c11),(2,x2,y2,c20,c21),(3,x3,y3,c30,c31),(4,x4,y4,c40,c41)])
        };
        (@rows $x:expr, $y:expr, $kd:expr, $od:expr, $o:expr, $wp:expr, $b0:expr, $b1:expr, $hb:expr, $acc:expr, [0,1,2,3]) => {
            gemm_tile16!(@impl $x, $y, $kd, $od, $o, $wp, $b0, $b1, $hb, $acc, [(0,x0,y0,c00,c01),(1,x1,y1,c10,c11),(2,x2,y2,c20,c21),(3,x3,y3,c30,c31)])
        };
        (@rows $x:expr, $y:expr, $kd:expr, $od:expr, $o:expr, $wp:expr, $b0:expr, $b1:expr, $hb:expr, $acc:expr, [0,1,2]) => {
            gemm_tile16!(@impl $x, $y, $kd, $od, $o, $wp, $b0, $b1, $hb, $acc, [(0,x0,y0,c00,c01),(1,x1,y1,c10,c11),(2,x2,y2,c20,c21)])
        };
        (@rows $x:expr, $y:expr, $kd:expr, $od:expr, $o:expr, $wp:expr, $b0:expr, $b1:expr, $hb:expr, $acc:expr, [0,1]) => {
            gemm_tile16!(@impl $x, $y, $kd, $od, $o, $wp, $b0, $b1, $hb, $acc, [(0,x0,y0,c00,c01),(1,x1,y1,c10,c11)])
        };
        (@rows $x:expr, $y:expr, $kd:expr, $od:expr, $o:expr, $wp:expr, $b0:expr, $b1:expr, $hb:expr, $acc:expr, [0]) => {
            gemm_tile16!(@impl $x, $y, $kd, $od, $o, $wp, $b0, $b1, $hb, $acc, [(0,x0,y0,c00,c01)])
        };
    }

    macro_rules! gemm_tail8 {
        ($x:expr, $y:expr, $kd:expr, $od:expr, $o:expr, $panel:expr, $b0:expr, [$(($r:expr, $xr:ident, $yr:ident, $c0:ident)),+]) => {{
            $(let ($xr, $yr) = ($x.add($r * $kd), $y.add($r * $od));)+
            $(let mut $c0 = $b0;)+
            let mut wp = $panel;
            for k in 0..$kd {
                let vw = _mm256_load_ps(wp); wp = wp.add(8);
                $($c0 = _mm256_fmadd_ps(_mm256_broadcast_ss(&*$xr.add(k)), vw, $c0);)+
            }
            $(_mm256_storeu_ps($yr.add($o), $c0);)+
        }};
    }

    macro_rules! gemm_chunk_panels {
        ($x_ptr:expr, $y_ptr:expr, $rem:expr, $full6:expr, $kd:expr, $od:expr, $np:expr, $w_base:expr, $bp:expr, true, $acc:expr) => {{
            for p in 0usize..$np {
                let o = p * 16;
                let panel = $w_base.add(p * $kd * 16);
                let (b0, b1) = (_mm256_loadu_ps($bp.add(o)), _mm256_loadu_ps($bp.add(o + 8)));
                gemm_chunk_panels!(@run $x_ptr, $y_ptr, $rem, $full6, $kd, $od, o, panel, b0, b1, true, $acc);
            }
        }};
        ($x_ptr:expr, $y_ptr:expr, $rem:expr, $full6:expr, $kd:expr, $od:expr, $np:expr, $w_base:expr, $z:expr, false, $acc:expr) => {{
            for p in 0usize..$np {
                let o = p * 16;
                let panel = $w_base.add(p * $kd * 16);
                gemm_chunk_panels!(@run $x_ptr, $y_ptr, $rem, $full6, $kd, $od, o, panel, $z, $z, false, $acc);
            }
        }};
        (@run $x_ptr:expr, $y_ptr:expr, $rem:expr, $full6:expr, $kd:expr, $od:expr, $o:expr, $panel:expr, $b0:expr, $b1:expr, $hb:expr, $acc:expr) => {{
            let mut r = 0usize;
            while r < $full6 {
                gemm_tile16!($x_ptr.add(r * $kd), $y_ptr.add(r * $od), $kd, $od, $o, $panel, $b0, $b1, $hb, $acc, [0,1,2,3,4,5]);
                r += 6;
            }
            match $rem - r {
                0 => {}
                1 => gemm_tile16!($x_ptr.add(r * $kd), $y_ptr.add(r * $od), $kd, $od, $o, $panel, $b0, $b1, $hb, $acc, [0]),
                2 => gemm_tile16!($x_ptr.add(r * $kd), $y_ptr.add(r * $od), $kd, $od, $o, $panel, $b0, $b1, $hb, $acc, [0,1]),
                3 => gemm_tile16!($x_ptr.add(r * $kd), $y_ptr.add(r * $od), $kd, $od, $o, $panel, $b0, $b1, $hb, $acc, [0,1,2]),
                4 => gemm_tile16!($x_ptr.add(r * $kd), $y_ptr.add(r * $od), $kd, $od, $o, $panel, $b0, $b1, $hb, $acc, [0,1,2,3]),
                _ => gemm_tile16!($x_ptr.add(r * $kd), $y_ptr.add(r * $od), $kd, $od, $o, $panel, $b0, $b1, $hb, $acc, [0,1,2,3,4]),
            }
        }};
    }

    /// L1-blocked (`M_BLK=48`) panel-outer 6x16 GEMM for bias-bearing `out_dim == 48` encoders (`m_enc_0/1`, `c_enc_hm`).
    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn linear_out48_bias_avx2(x: &[f32], rows: usize, w: &PackedLinear, y: &mut [f32]) {
        debug_assert_eq!(w.out_dim, D_MODEL);
        let k_dim = w.in_dim;
        let w_base = w.w_packed.as_ptr();
        let bp = w.bias.as_deref().unwrap().as_ptr();
        let (x_ptr, y_ptr) = (x.as_ptr(), y.as_mut_ptr());
        let mut base = 0usize;
        while base < rows {
            let rem = (rows - base).min(M_BLK);
            let full6 = (rem / 6) * 6;
            gemm_chunk_panels!(x_ptr.add(base * k_dim), y_ptr.add(base * D_MODEL), rem, full6, k_dim, D_MODEL, 3, w_base, bp, true, false);
            base += rem;
        }
    }

    /// Specialized bias-free `k=48`, compile-time `OUT_DIM` (`48` or `144`), no `M_BLK` split
    /// for slot-grouped `rows <= QKV_CAP` (eliminates 2x-4x weight panel reloads in `49..=64` groups!).
    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn linear_k48_nobias_avx2<const OUT_DIM: usize, const ACC: bool>(
        x: &[f32],
        rows: usize,
        w: &PackedLinear,
        y: &mut [f32],
    ) {
        debug_assert_eq!(w.in_dim, D_MODEL);
        debug_assert_eq!(w.out_dim, OUT_DIM);
        debug_assert!(w.bias.is_none());
        let zero = _mm256_setzero_ps();
        let full6 = (rows / 6) * 6;
        gemm_chunk_panels!(x.as_ptr(), y.as_mut_ptr(), rows, full6, D_MODEL, OUT_DIM, OUT_DIM / 16, w.w_packed.as_ptr(), zero, false, ACC);
    }

    #[inline]
    #[target_feature(enable = "avx2,fma")]
    unsafe fn silu_inplace_8x_avx2<const ALIGNED: bool>(ptr: *mut f32, n: usize) {
        debug_assert!(n % 8 == 0);
        if ALIGNED { debug_assert_eq!((ptr as usize) & 31, 0); }
        macro_rules! ld { ($p:expr) => { if ALIGNED { _mm256_load_ps($p) } else { _mm256_loadu_ps($p) } }; }
        macro_rules! st { ($p:expr, $v:expr) => { if ALIGNED { _mm256_store_ps($p, $v) } else { _mm256_storeu_ps($p, $v) } }; }
        let mut i = 0usize;
        while i + 16 <= n {
            let a = ld!(ptr.add(i));
            let b = ld!(ptr.add(i + 8));
            st!(ptr.add(i), silu_ps_avx2(a));
            st!(ptr.add(i + 8), silu_ps_avx2(b));
            i += 16;
        }
        if i < n {
            st!(ptr.add(i), silu_ps_avx2(ld!(ptr.add(i))));
        }
    }

    /// Chunked (`FFN_CHUNK=36`) fused `g_proj_0 (10 -> 48) + LN(48) + SiLU + h1` straight into `h_cur`!
    /// Loads `ln_w`/`ln_b` only inside the LN loop so `gemm_tile16!` has zero live register pressure.
    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn g_proj_fused_avx2(
        g_in: &[f32],
        h1: &[f32],
        rows: usize,
        w: &PackedLinear,
        ln: &LayerNorm,
        out: &mut [f32],
    ) {
        let mut y_buf = AlignedUninit::<{ FFN_CHUNK * D_MODEL }>::uninit();
        let (xp_all, hp_all, op_all) = (g_in.as_ptr(), h1.as_ptr(), out.as_mut_ptr());
        let w_base = w.w_packed.as_ptr();
        let bp = w.bias.as_deref().unwrap().as_ptr();
        let (wp, lbp) = (ln.weight.as_ptr(), ln.bias.as_ptr());

        let mut base_t = 0usize;
        while base_t < rows {
            let rem = (rows - base_t).min(FFN_CHUNK);
            let x_ptr = xp_all.add(base_t * 10);
            let y_ptr = y_buf.as_mut_ptr();
            let full6 = (rem / 6) * 6;
            gemm_chunk_panels!(x_ptr, y_ptr, rem, full6, 10usize, D_MODEL, 3, w_base, bp, true, false);
            for r in 0..rem {
                let yr = y_ptr.add(r * D_MODEL);
                ln48_store!(
                    _mm256_load_ps(yr), _mm256_load_ps(yr.add(8)), _mm256_load_ps(yr.add(16)),
                    _mm256_load_ps(yr.add(24)), _mm256_load_ps(yr.add(32)), _mm256_load_ps(yr.add(40)),
                    wp, lbp, yr
                );
            }
            let (hr, or) = (hp_all.add(base_t * D_MODEL), op_all.add(base_t * D_MODEL));
            let total = rem * D_MODEL;
            debug_assert!(total % 16 == 0);
            let mut i = 0usize;
            while i < total {
                let a = silu_ps_avx2(_mm256_load_ps(y_ptr.add(i)));
                let b = silu_ps_avx2(_mm256_load_ps(y_ptr.add(i + 8)));
                _mm256_storeu_ps(or.add(i), _mm256_add_ps(a, _mm256_loadu_ps(hr.add(i))));
                _mm256_storeu_ps(or.add(i + 8), _mm256_add_ps(b, _mm256_loadu_ps(hr.add(i + 8))));
                i += 16;
            }
            base_t += rem;
        }
    }

    /// Chunked (`FFN_CHUNK=36`, empirical L1D optimum) fused `ln2 -> ff1(48->96) -> SiLU -> ff2(96->48) + h`,
    /// and optionally fusing `rank_head1`/`rank_head2` while `h` is hot in L1D!
    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn ffn_fused_avx2(
        h: &mut [f32],
        rows: usize,
        blk: &SetAttnWeights,
        mut rank_head: Option<(&F32Head, Option<&[f32]>, &mut [f32])>,
    ) {
        const MID: usize = 2 * D_MODEL;
        let mut x_buf = AlignedUninit::<{ FFN_CHUNK * D_MODEL }>::uninit();
        let mut m_buf = AlignedUninit::<{ FFN_CHUNK * MID }>::uninit();
        let hp_all = h.as_mut_ptr();
        let (wp, lbp) = (blk.ln2.weight.as_ptr(), blk.ln2.bias.as_ptr());
        let ff1_w = blk.ff1.w_packed.as_ptr();
        let ff1_b = blk.ff1.bias.as_deref().unwrap().as_ptr();
        let ff2_w = blk.ff2.w_packed.as_ptr();
        let ff2_b = blk.ff2.bias.as_deref().unwrap().as_ptr();

        let mut base_t = 0usize;
        while base_t < rows {
            let rem = (rows - base_t).min(FFN_CHUNK);
            let h_ptr = hp_all.add(base_t * D_MODEL);
            let x_ptr = x_buf.as_mut_ptr();
            let m_ptr = m_buf.as_mut_ptr();
            for r in 0..rem {
                let hr = h_ptr.add(r * D_MODEL);
                ln48_store!(
                    _mm256_loadu_ps(hr), _mm256_loadu_ps(hr.add(8)), _mm256_loadu_ps(hr.add(16)),
                    _mm256_loadu_ps(hr.add(24)), _mm256_loadu_ps(hr.add(32)), _mm256_loadu_ps(hr.add(40)),
                    wp, lbp, x_ptr.add(r * D_MODEL)
                );
            }
            let full6 = (rem / 6) * 6;
            gemm_chunk_panels!(x_ptr, m_ptr, rem, full6, D_MODEL, MID, 6, ff1_w, ff1_b, true, false);
            silu_inplace_8x_avx2::<true>(m_ptr, rem * MID);
            gemm_chunk_panels!(m_ptr, h_ptr, rem, full6, MID, D_MODEL, 3, ff2_w, ff2_b, true, true);
            if let Some((head, s1_opt, ref mut dst_all)) = rank_head {
                let dst = dst_all.as_mut_ptr().add(base_t);
                match s1_opt {
                    Some(s1) => f32_head_kp48_avx2::<true>(h_ptr, rem, head, s1.as_ptr().add(base_t), dst),
                    None => f32_head_kp48_avx2::<false>(h_ptr, rem, head, core::ptr::null(), dst),
                }
            }
            base_t += rem;
        }
    }

    /// Single-pass fused sparse `KMajor48` projection + `LayerNorm(48)` + `SiLU` across ALL candidates,
    /// keeping only `c0..c5` + `vx` live inside the `tzcnt` loop (zero YMM spills!) and packing `xc_sel_pad`.
    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn c_enc_sparse_avx2(
        doc: &super::ResidualDoc,
        order: &[u32],
        slot_ranges: &[(usize, usize)],
        hm_base: &[f32],
        w: &KMajor48,
        ln: &LayerNorm,
        xc_sel_cols: &[usize; super::XC_SEL_LEN],
        h1: &mut [f32],
        xc_sel_pad: &mut [f32],
        auth_ids: &mut [u32],
    ) {
        let (wp, bp) = (ln.weight.as_ptr(), ln.bias.as_ptr());
        let (h1_ptr, xs_ptr, aid_ptr, hm_ptr) = (h1.as_mut_ptr(), xc_sel_pad.as_mut_ptr(), auth_ids.as_mut_ptr(), hm_base.as_ptr());
        let w_km = w.w_km.as_ptr();
        let sc = *xc_sel_cols;
        let z = _mm256_setzero_ps();
        let mut flush_c = 0usize;
        let mut total_c = 0usize;

        for (i, &oi) in order.iter().enumerate() {
            let s = &doc.slots[oi as usize];
            let (cs, _) = slot_ranges[i];
            let base = hm_ptr.add(i * D_MODEL);
            for (j, cand) in s.cands.iter().enumerate() {
                let c = cs + j;
                let x = cand.feats.as_ptr();
                let mut mask = (_mm256_movemask_ps(_mm256_cmp_ps(_mm256_loadu_ps(x), z, _CMP_NEQ_UQ)) as u64)
                    | ((_mm256_movemask_ps(_mm256_cmp_ps(_mm256_loadu_ps(x.add(8)), z, _CMP_NEQ_UQ)) as u64) << 8)
                    | ((_mm256_movemask_ps(_mm256_cmp_ps(_mm256_loadu_ps(x.add(16)), z, _CMP_NEQ_UQ)) as u64) << 16)
                    | ((_mm256_movemask_ps(_mm256_cmp_ps(_mm256_loadu_ps(x.add(24)), z, _CMP_NEQ_UQ)) as u64) << 24)
                    | ((_mm256_movemask_ps(_mm256_cmp_ps(_mm256_loadu_ps(x.add(32)), z, _CMP_NEQ_UQ)) as u64) << 32);
                let (mut c0, mut c1, mut c2, mut c3, mut c4, mut c5) = (
                    _mm256_loadu_ps(base), _mm256_loadu_ps(base.add(8)), _mm256_loadu_ps(base.add(16)),
                    _mm256_loadu_ps(base.add(24)), _mm256_loadu_ps(base.add(32)), _mm256_loadu_ps(base.add(40)),
                );
                while mask != 0 {
                    let k = mask.trailing_zeros() as usize;
                    mask &= mask - 1;
                    let vx = _mm256_broadcast_ss(&*x.add(k));
                    let wpk = w_km.add(k * D_MODEL);
                    c0 = _mm256_fmadd_ps(vx, _mm256_load_ps(wpk), c0);
                    c1 = _mm256_fmadd_ps(vx, _mm256_load_ps(wpk.add(8)), c1);
                    c2 = _mm256_fmadd_ps(vx, _mm256_load_ps(wpk.add(16)), c2);
                    c3 = _mm256_fmadd_ps(vx, _mm256_load_ps(wpk.add(24)), c3);
                    c4 = _mm256_fmadd_ps(vx, _mm256_load_ps(wpk.add(32)), c4);
                    c5 = _mm256_fmadd_ps(vx, _mm256_load_ps(wpk.add(40)), c5);
                }
                ln48_store!(c0, c1, c2, c3, c4, c5, wp, bp, h1_ptr.add(c * D_MODEL));
                let xs = xs_ptr.add(c * 16);
                for u in 0..super::XC_SEL_LEN { *xs.add(u) = cand.feats[sc[u]]; }
                *xs.add(13) = 0.0; *xs.add(14) = 0.0; *xs.add(15) = 0.0;
                *aid_ptr.add(c) = cand.auth_id;
                total_c = c + 1;
            }
            // Flush SiLU in L1D-hot batches so all 11 SiLU constants stay hoisted across candidates!
            if total_c - flush_c >= 32 {
                silu_inplace_8x_avx2::<false>(h1_ptr.add(flush_c * D_MODEL), (total_c - flush_c) * D_MODEL);
                flush_c = total_c;
            }
        }
        if flush_c < total_c {
            silu_inplace_8x_avx2::<false>(h1_ptr.add(flush_c * D_MODEL), (total_c - flush_c) * D_MODEL);
        }
    }

    /// Chunked (`FFN_CHUNK=36`) fused `gate_mlp_0 (128->40) -> LN(40) -> SiLU -> gate_mlp_out (40->1)`.
    /// Keeps intermediate `[36, 40]` tile in L1D (5.6 KiB) and eliminates `scratch.gate_h`.
    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn gate_mlp_fused_avx2(
        gate_in: &[f32],
        rows: usize,
        w: &PackedLinear,
        ln: &LayerNorm,
        head: &F32Head,
        z_out: &mut [f32],
    ) {
        const IN_D: usize = 128;
        const H_D: usize = 40;
        const INV40: f32 = 1.0 / 40.0;
        let mut y_buf = AlignedUninit::<{ FFN_CHUNK * H_D }>::uninit();
        let (xp_all, zp_all) = (gate_in.as_ptr(), z_out.as_mut_ptr());
        let w_base = w.w_packed.as_ptr();
        let bp = w.bias.as_deref().unwrap().as_ptr();
        let (wp, lbp, hp) = (ln.weight.as_ptr(), ln.bias.as_ptr(), head.weight.as_ptr());

        let mut base_t = 0usize;
        while base_t < rows {
            let rem = (rows - base_t).min(FFN_CHUNK);
            let x_ptr = xp_all.add(base_t * IN_D);
            let y_ptr = y_buf.as_mut_ptr();
            let full6 = (rem / 6) * 6;
            gemm_chunk_panels!(x_ptr, y_ptr, rem, full6, IN_D, H_D, 2, w_base, bp, true, false);
            {
                let o = 32usize;
                let panel = w_base.add(2 * IN_D * 16);
                let b0 = _mm256_loadu_ps(bp.add(o));
                let mut r = 0usize;
                while r < full6 {
                    gemm_tail8!(x_ptr.add(r * IN_D), y_ptr.add(r * H_D), IN_D, H_D, o, panel, b0, [(0,x0,y0,c0),(1,x1,y1,c1),(2,x2,y2,c2),(3,x3,y3,c3),(4,x4,y4,c4),(5,x5,y5,c5)]);
                    r += 6;
                }
                while r < rem {
                    gemm_tail8!(x_ptr.add(r * IN_D), y_ptr.add(r * H_D), IN_D, H_D, o, panel, b0, [(0,x0,y0,c0)]);
                    r += 1;
                }
            }
            for r in 0..rem {
                let yr = y_ptr.add(r * H_D);
                let (v0, v1, v2, v3, v4) = (_mm256_load_ps(yr), _mm256_load_ps(yr.add(8)), _mm256_load_ps(yr.add(16)), _mm256_load_ps(yr.add(24)), _mm256_load_ps(yr.add(32)));
                let vm = _mm256_set1_ps(hsum_ps_avx2(_mm256_add_ps(_mm256_add_ps(_mm256_add_ps(v0, v1), _mm256_add_ps(v2, v3)), v4)) * INV40);
                let (d0, d1, d2, d3, d4) = (_mm256_sub_ps(v0, vm), _mm256_sub_ps(v1, vm), _mm256_sub_ps(v2, vm), _mm256_sub_ps(v3, vm), _mm256_sub_ps(v4, vm));
                let q0 = _mm256_fmadd_ps(d1, d1, _mm256_mul_ps(d0, d0));
                let q1 = _mm256_fmadd_ps(d3, d3, _mm256_mul_ps(d2, d2));
                let vv = _mm256_add_ps(_mm256_add_ps(q0, q1), _mm256_mul_ps(d4, d4));
                let vi = rsqrt_nr_bcast_avx2(hsum_ps_avx2(vv) * INV40 + LN_EPS);
                macro_rules! norm { ($d:expr, $off:expr) => {
                    _mm256_store_ps(yr.add($off), _mm256_fmadd_ps(_mm256_mul_ps($d, vi), _mm256_loadu_ps(wp.add($off)), _mm256_loadu_ps(lbp.add($off))));
                }; }
                norm!(d0, 0); norm!(d1, 8); norm!(d2, 16); norm!(d3, 24); norm!(d4, 32);
            }
            silu_inplace_8x_avx2::<true>(y_ptr, rem * H_D);
            let (h0, h1, h2, h3, h4) = (
                _mm256_loadu_ps(hp), _mm256_loadu_ps(hp.add(8)), _mm256_loadu_ps(hp.add(16)),
                _mm256_loadu_ps(hp.add(24)), _mm256_loadu_ps(hp.add(32)),
            );
            macro_rules! dot40 { ($yp:expr) => {{
                let mut a = _mm256_mul_ps(_mm256_load_ps($yp), h0);
                a = _mm256_fmadd_ps(_mm256_load_ps($yp.add(8)), h1, a);
                a = _mm256_fmadd_ps(_mm256_load_ps($yp.add(16)), h2, a);
                a = _mm256_fmadd_ps(_mm256_load_ps($yp.add(24)), h3, a);
                _mm256_fmadd_ps(_mm256_load_ps($yp.add(32)), h4, a)
            }}; }
            let vb = _mm_set1_ps(head.bias);
            let mut r = 0usize;
            while r + 4 <= rem {
                let y0 = y_ptr.add(r * H_D);
                _mm_storeu_ps(
                    zp_all.add(base_t + r),
                    _mm_add_ps(hsum4_avx2(dot40!(y0), dot40!(y0.add(H_D)), dot40!(y0.add(2 * H_D)), dot40!(y0.add(3 * H_D))), vb),
                );
                r += 4;
            }
            while r < rem {
                *zp_all.add(base_t + r) = hsum_ps_avx2(dot40!(y_ptr.add(r * H_D))) + head.bias;
                r += 1;
            }
            base_t += rem;
        }
    }

    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn layernorm_avx2<const APPLY_SILU: bool>(x: &[f32], rows: usize, ln: &LayerNorm, y: &mut [f32]) {
        debug_assert_eq!(ln.weight.len(), D_MODEL);
        let (xp, yp, wp, bp) = (x.as_ptr(), y.as_mut_ptr(), ln.weight.as_ptr(), ln.bias.as_ptr());
        for t in 0..rows {
            let off = t * D_MODEL;
            let xr = xp.add(off);
            ln48_store!(
                _mm256_loadu_ps(xr), _mm256_loadu_ps(xr.add(8)), _mm256_loadu_ps(xr.add(16)),
                _mm256_loadu_ps(xr.add(24)), _mm256_loadu_ps(xr.add(32)), _mm256_loadu_ps(xr.add(40)),
                wp, bp, yp.add(off)
            );
        }
        if APPLY_SILU {
            silu_inplace_8x_avx2::<false>(yp, rows * D_MODEL);
        }
    }

    /// Specialized `kp == 48` head dot with hoisted weights and optional fused `add_src` (`s1`).
    #[target_feature(enable = "avx2,fma")]
    unsafe fn f32_head_kp48_avx2<const HAS_ADD: bool>(
        xp: *const f32,
        rows: usize,
        head: &F32Head,
        add_src: *const f32,
        yp: *mut f32,
    ) {
        debug_assert_eq!(head.in_pad, D_MODEL);
        let wp = head.weight.as_ptr();
        let (w0, w1, w2, w3, w4, w5) = (
            _mm256_loadu_ps(wp), _mm256_loadu_ps(wp.add(8)), _mm256_loadu_ps(wp.add(16)),
            _mm256_loadu_ps(wp.add(24)), _mm256_loadu_ps(wp.add(32)), _mm256_loadu_ps(wp.add(40)),
        );
        macro_rules! dot48 { ($p:expr) => {{
            let mut a = _mm256_mul_ps(_mm256_loadu_ps($p), w0);
            a = _mm256_fmadd_ps(_mm256_loadu_ps($p.add(8)), w1, a);
            a = _mm256_fmadd_ps(_mm256_loadu_ps($p.add(16)), w2, a);
            a = _mm256_fmadd_ps(_mm256_loadu_ps($p.add(24)), w3, a);
            a = _mm256_fmadd_ps(_mm256_loadu_ps($p.add(32)), w4, a);
            _mm256_fmadd_ps(_mm256_loadu_ps($p.add(40)), w5, a)
        }}; }
        let vb = _mm_set1_ps(head.bias);
        let mut t = 0usize;
        while t + 4 <= rows {
            let x0 = xp.add(t * D_MODEL);
            let mut r = _mm_add_ps(
                hsum4_avx2(dot48!(x0), dot48!(x0.add(D_MODEL)), dot48!(x0.add(2 * D_MODEL)), dot48!(x0.add(3 * D_MODEL))),
                vb,
            );
            if HAS_ADD { r = _mm_add_ps(r, _mm_loadu_ps(add_src.add(t))); }
            _mm_storeu_ps(yp.add(t), r);
            t += 4;
        }
        while t < rows {
            let mut v = hsum_ps_avx2(dot48!(xp.add(t * D_MODEL))) + head.bias;
            if HAS_ADD { v += *add_src.add(t); }
            *yp.add(t) = v;
            t += 1;
        }
    }

    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn f32_head_avx2(x: &[f32], rows: usize, head: &F32Head, y: &mut [f32]) {
        let kp = head.in_pad;
        let (wp, xp, yp) = (head.weight.as_ptr(), x.as_ptr(), y.as_mut_ptr());
        let vb = _mm_set1_ps(head.bias);
        let mut t = 0usize;
        while t + 4 <= rows {
            let (x0, x1, x2, x3) = (xp.add(t * kp), xp.add((t + 1) * kp), xp.add((t + 2) * kp), xp.add((t + 3) * kp));
            let (mut a0, mut a1, mut a2, mut a3) = (_mm256_setzero_ps(), _mm256_setzero_ps(), _mm256_setzero_ps(), _mm256_setzero_ps());
            let mut k = 0usize;
            while k < kp {
                let vw = _mm256_loadu_ps(wp.add(k));
                a0 = _mm256_fmadd_ps(_mm256_loadu_ps(x0.add(k)), vw, a0);
                a1 = _mm256_fmadd_ps(_mm256_loadu_ps(x1.add(k)), vw, a1);
                a2 = _mm256_fmadd_ps(_mm256_loadu_ps(x2.add(k)), vw, a2);
                a3 = _mm256_fmadd_ps(_mm256_loadu_ps(x3.add(k)), vw, a3);
                k += 8;
            }
            _mm_storeu_ps(yp.add(t), _mm_add_ps(hsum4_avx2(a0, a1, a2, a3), vb));
            t += 4;
        }
        while t < rows {
            let xr = xp.add(t * kp);
            let mut acc = _mm256_setzero_ps();
            let mut k = 0usize;
            while k < kp {
                acc = _mm256_fmadd_ps(_mm256_loadu_ps(xr.add(k)), _mm256_loadu_ps(wp.add(k)), acc);
                k += 8;
            }
            *yp.add(t) = hsum_ps_avx2(acc) + head.bias;
            t += 1;
        }
    }

    #[inline]
    #[target_feature(enable = "avx2,fma")]
    unsafe fn partial12(qa8: __m256, qa4: __m128, kb: *const f32) -> __m128 {
        let p8 = _mm256_mul_ps(qa8, _mm256_loadu_ps(kb));
        let p4 = _mm_mul_ps(qa4, _mm_loadu_ps(kb.add(8)));
        _mm_add_ps(_mm_add_ps(_mm256_castps256_ps128(p8), _mm256_extractf128_ps(p8, 1)), p4)
    }

    #[inline]
    #[target_feature(enable = "avx2")]
    unsafe fn hsum4_sse(s0: __m128, s1: __m128, s2: __m128, s3: __m128) -> __m128 {
        _mm_hadd_ps(_mm_hadd_ps(s0, s1), _mm_hadd_ps(s2, s3))
    }

    #[inline]
    #[target_feature(enable = "avx2")]
    unsafe fn transpose_k_into_kt8<const FULL8: bool>(qkv: *const f32, cs0: usize, cnt: usize, k_off: usize, dst: *mut f32) {
        #[inline]
        #[target_feature(enable = "avx2")]
        unsafe fn t4<const FULL: bool>(r0: *const f32, cnt: usize, d0: usize) -> (__m128, __m128, __m128, __m128) {
            let z = _mm_setzero_ps();
            let t0 = if FULL || cnt > 0 { _mm_loadu_ps(r0.add(d0)) } else { z };
            let t1 = if FULL || cnt > 1 { _mm_loadu_ps(r0.add(144 + d0)) } else { z };
            let t2 = if FULL || cnt > 2 { _mm_loadu_ps(r0.add(288 + d0)) } else { z };
            let t3 = if FULL || cnt > 3 { _mm_loadu_ps(r0.add(432 + d0)) } else { z };
            let u0 = _mm_unpacklo_ps(t0, t1);
            let u1 = _mm_unpackhi_ps(t0, t1);
            let u2 = _mm_unpacklo_ps(t2, t3);
            let u3 = _mm_unpackhi_ps(t2, t3);
            (_mm_movelh_ps(u0, u2), _mm_movehl_ps(u2, u0), _mm_movelh_ps(u1, u3), _mm_movehl_ps(u3, u1))
        }
        let p0 = qkv.add(cs0 * 144 + k_off);
        let p1 = p0.add(4 * 144);
        let z = _mm_setzero_ps();
        for blk in 0..3usize {
            let d0 = blk * 4;
            let (a0, a1, a2, a3) = t4::<FULL8>(p0, cnt, d0);
            let (b0, b1, b2, b3) = if FULL8 { t4::<true>(p1, 4, d0) }
                else if cnt > 4 { t4::<false>(p1, cnt - 4, d0) }
                else { (z, z, z, z) };
            let dp = dst.add(d0 * 8);
            _mm256_store_ps(dp, _mm256_insertf128_ps(_mm256_castps128_ps256(a0), b0, 1));
            _mm256_store_ps(dp.add(8), _mm256_insertf128_ps(_mm256_castps128_ps256(a1), b1, 1));
            _mm256_store_ps(dp.add(16), _mm256_insertf128_ps(_mm256_castps128_ps256(a2), b2, 1));
            _mm256_store_ps(dp.add(24), _mm256_insertf128_ps(_mm256_castps128_ps256(a3), b3, 1));
        }
    }

    /// Zero-port-5 aligned-broadcast AVX2 4-head set attention (`shift` subtracts `m1_end`).
    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn set_attention_avx2(qkv: &[f32], slot_ranges: &[(usize, usize)], shift: usize, out: &mut [f32]) {
        macro_rules! for_cnt8 {
            ($cnt:expr, $m:ident) => {{
                $m!(0);
                if $cnt > 1 { $m!(1); }
                if $cnt > 2 { $m!(2); }
                if $cnt > 3 { $m!(3); }
                if $cnt > 4 { $m!(4); }
                if $cnt > 5 { $m!(5); }
                if $cnt > 6 { $m!(6); }
                if $cnt > 7 { $m!(7); }
            }};
        }
        macro_rules! accum_pair {
            ($a08:ident, $a18:ident, $a04_14:ident, $wbp:expr, $off:expr, $r:expr, $v8:expr, $v4:expr) => {{
                let b0 = _mm256_broadcast_ss(&*$wbp.add($off + $r));
                let b1 = _mm256_broadcast_ss(&*$wbp.add($off + 8 + $r));
                $a08 = _mm256_fmadd_ps(b0, $v8, $a08);
                $a18 = _mm256_fmadd_ps(b1, $v8, $a18);
                $a04_14 = _mm256_fmadd_ps(_mm256_blend_ps(b0, b1, 0xF0), $v4, $a04_14);
            }};
        }
        macro_rules! accum_half8 {
            ($wb:expr, $vp:expr, $cnt:expr, $(($a8a:ident, $a8b:ident, $a4:ident, $off:expr)),+) => {{
                let wbp: *const f32 = $wb;
                macro_rules! ov { ($r:expr) => {{
                    let vr = $vp.add($r * 144);
                    let v8 = _mm256_loadu_ps(vr);
                    let v4 = _mm256_broadcast_ps(&*(vr.add(8) as *const __m128));
                    $(accum_pair!($a8a, $a8b, $a4, wbp, $off, $r, v8, v4);)+
                }}; }
                for_cnt8!($cnt, ov);
            }};
        }
        macro_rules! dot_kt1 {
            ($kt:expr, [$(($qa:expr, $s:ident)),+]) => {{
                $(let mut $s = _mm256_setzero_ps();)+
                for d in 0..D_HEAD {
                    let vk = _mm256_load_ps($kt.add(d * 8));
                    $($s = _mm256_fmadd_ps(_mm256_broadcast_ss(&*$qa.add(d)), vk, $s);)+
                }
                ($($s),+)
            }};
        }
        macro_rules! dot_kt2 {
            ($kt0:expr, $kt1:expr, [$(($qa:expr, $sa:ident, $sb:ident)),+]) => {{
                $(let (mut $sa, mut $sb) = (_mm256_setzero_ps(), _mm256_setzero_ps());)+
                for d in 0..D_HEAD {
                    let (vk0, vk1) = (_mm256_load_ps($kt0.add(d * 8)), _mm256_load_ps($kt1.add(d * 8)));
                    $(let q = _mm256_broadcast_ss(&*$qa.add(d)); $sa = _mm256_fmadd_ps(q, vk0, $sa); $sb = _mm256_fmadd_ps(q, vk1, $sb);)+
                }
                ($(($sa, $sb)),+)
            }};
        }
        macro_rules! accum_half8_1q {
            ($a8:ident, $a4:ident, $w:expr, $vp:expr, $cnt:expr) => {{
                let mut wbuf1 = AlignedUninit::<8>::uninit();
                let wp1 = wbuf1.as_mut_ptr();
                _mm256_store_ps(wp1, $w);
                macro_rules! ov1 {
                    ($r:expr) => {{
                        let wb = _mm256_broadcast_ss(&*wp1.add($r));
                        let vr = $vp.add($r * 144);
                        $a8 = _mm256_fmadd_ps(wb, _mm256_loadu_ps(vr), $a8);
                        $a4 = _mm_fmadd_ps(_mm256_castps256_ps128(wb), _mm_loadu_ps(vr.add(8)), $a4);
                    }};
                }
                for_cnt8!($cnt, ov1);
            }};
        }

        macro_rules! store_2q {
            ($op:expr, $cs_a:expr, $q_off:expr, $a08:expr, $a18:expr, $a04_14:expr) => {{
                let (o0, o1) = ($op.add($cs_a * D_MODEL + $q_off), $op.add(($cs_a + 1) * D_MODEL + $q_off));
                _mm256_storeu_ps(o0, $a08); _mm_storeu_ps(o0.add(8), _mm256_castps256_ps128($a04_14));
                _mm256_storeu_ps(o1, $a18); _mm_storeu_ps(o1.add(8), _mm256_extractf128_ps($a04_14, 1));
            }};
        }
        macro_rules! store_1q {
            ($op:expr, $cs_a:expr, $q_off:expr, $a8:expr, $a4:expr) => {{
                let o0 = $op.add($cs_a * D_MODEL + $q_off);
                _mm256_storeu_ps(o0, $a8); _mm_storeu_ps(o0.add(8), $a4);
            }};
        }
        macro_rules! load_kt {
            ($qp:expr, $dst:expr, $cs0:expr, 8, $k_off:expr) => { transpose_k_into_kt8::<true>($qp, $cs0, 8, $k_off, $dst); };
            ($qp:expr, $dst:expr, $cs0:expr, $cnt:expr, $k_off:expr) => { transpose_k_into_kt8::<false>($qp, $cs0, $cnt, $k_off, $dst); };
        }
        let neg_inf = _mm256_set1_ps(-1e30_f32);
        let (qkv_ptr, out_ptr) = (qkv.as_ptr(), out.as_mut_ptr());

        for &(cs_raw, ce_raw) in slot_ranges {
            let (cs, ce) = (cs_raw - shift, ce_raw - shift);
            let k = ce - cs;
            if k <= 1 {
                if k == 1 { out[cs * D_MODEL..(cs + 1) * D_MODEL].copy_from_slice(&qkv[cs * 144 + 96..cs * 144 + 144]); }
                continue;
            }
            if k == 2 {
                let (r0, r1) = (qkv_ptr.add(cs * 144), qkv_ptr.add((cs + 1) * 144));
                let (o0, o1) = (out_ptr.add(cs * D_MODEL), out_ptr.add((cs + 1) * D_MODEL));
                let mut diffs = [0.0f32; 8];
                for h in 0..N_HEADS {
                    let (q_off, k_off) = (h * D_HEAD, D_MODEL + h * D_HEAD);
                    let (q0_8, q0_4) = (_mm256_loadu_ps(r0.add(q_off)), _mm_loadu_ps(r0.add(q_off + 8)));
                    let (q1_8, q1_4) = (_mm256_loadu_ps(r1.add(q_off)), _mm_loadu_ps(r1.add(q_off + 8)));
                    let d = hsum4_sse(
                        partial12(q0_8, q0_4, r0.add(k_off)), partial12(q0_8, q0_4, r1.add(k_off)),
                        partial12(q1_8, q1_4, r0.add(k_off)), partial12(q1_8, q1_4, r1.add(k_off)),
                    );
                    let mut arr = [0.0f32; 4];
                    _mm_storeu_ps(arr.as_mut_ptr(), d);
                    diffs[h * 2] = arr[1] - arr[0];
                    diffs[h * 2 + 1] = arr[3] - arr[2];
                }
                let p0v = rcp_nr_avx2(_mm256_add_ps(_mm256_set1_ps(1.0), exp2_ps_avx2(_mm256_loadu_ps(diffs.as_ptr()))));
                let mut p0s = [0.0f32; 8];
                _mm256_storeu_ps(p0s.as_mut_ptr(), p0v);
                for h in 0..N_HEADS {
                    let (q_off, v_off) = (h * D_HEAD, 2 * D_MODEL + h * D_HEAD);
                    let (v0_8, v0_4) = (_mm256_loadu_ps(r0.add(v_off)), _mm_loadu_ps(r0.add(v_off + 8)));
                    let (v1_8, v1_4) = (_mm256_loadu_ps(r1.add(v_off)), _mm_loadu_ps(r1.add(v_off + 8)));
                    let (w01, w11) = (_mm256_set1_ps(1.0 - p0s[h * 2]), _mm256_set1_ps(1.0 - p0s[h * 2 + 1]));
                    let (dv8, dv4) = (_mm256_sub_ps(v1_8, v0_8), _mm_sub_ps(v1_4, v0_4));
                    _mm256_storeu_ps(o0.add(q_off), _mm256_fmadd_ps(w01, dv8, v0_8));
                    _mm_storeu_ps(o0.add(q_off + 8), _mm_fmadd_ps(_mm256_castps256_ps128(w01), dv4, v0_4));
                    _mm256_storeu_ps(o1.add(q_off), _mm256_fmadd_ps(w11, dv8, v0_8));
                    _mm_storeu_ps(o1.add(q_off + 8), _mm_fmadd_ps(_mm256_castps256_ps128(w11), dv4, v0_4));
                }
                continue;
            }
            if k <= 8 {
                let mask = _mm256_castsi256_ps(_mm256_loadu_si256(TAIL_MASK8[k].as_ptr() as *const __m256i));
                let mut kt_buf = AlignedUninit::<{ D_HEAD * 8 }>::uninit();
                let kt = kt_buf.as_mut_ptr();
                macro_rules! sm8 { ($s:expr) => {{
                    let sm = _mm256_blendv_ps(neg_inf, $s, mask);
                    let e = _mm256_and_ps(exp2_nonpos_ps_avx2(_mm256_sub_ps(sm, hmax_bcast_avx2(sm))), mask);
                    _mm256_mul_ps(e, rcp_nr_avx2(hsum_bcast_avx2(e)))
                }}; }
                for h in 0..N_HEADS {
                    let (q_off, k_off, v_off) = (h * D_HEAD, D_MODEL + h * D_HEAD, 2 * D_MODEL + h * D_HEAD);
                    load_kt!(qkv_ptr, kt, cs, k, k_off);
                    let vbase = qkv_ptr.add(cs * 144 + v_off);
                    let mut a = 0usize;
                    while a + 4 <= k {
                        let qa0 = qkv_ptr.add((cs + a) * 144 + q_off);
                        let (qa1, qa2, qa3) = (qa0.add(144), qa0.add(288), qa0.add(432));
                        let (s0, s1, s2, s3) = dot_kt1!(kt, [(qa0, s0), (qa1, s1), (qa2, s2), (qa3, s3)]);
                        let mut wbuf = AlignedUninit::<32>::uninit();
                        let wbp = wbuf.as_mut_ptr();
                        _mm256_store_ps(wbp, sm8!(s0));
                        _mm256_store_ps(wbp.add(8), sm8!(s1));
                        _mm256_store_ps(wbp.add(16), sm8!(s2));
                        _mm256_store_ps(wbp.add(24), sm8!(s3));
                        let (mut a08, mut a18, mut a28, mut a38) = (_mm256_setzero_ps(), _mm256_setzero_ps(), _mm256_setzero_ps(), _mm256_setzero_ps());
                        let (mut a04_14, mut a24_34) = (_mm256_setzero_ps(), _mm256_setzero_ps());
                        accum_half8!(wbp, vbase, k, (a08, a18, a04_14, 0), (a28, a38, a24_34, 16));
                        store_2q!(out_ptr, cs + a, q_off, a08, a18, a04_14);
                        store_2q!(out_ptr, cs + a + 2, q_off, a28, a38, a24_34);
                        a += 4;
                    }
                    if a + 2 <= k {
                        let qa0 = qkv_ptr.add((cs + a) * 144 + q_off);
                        let qa1 = qa0.add(144);
                        let (s0, s1) = dot_kt1!(kt, [(qa0, s0), (qa1, s1)]);
                        let mut wbuf2 = AlignedUninit::<16>::uninit();
                        let wbp = wbuf2.as_mut_ptr();
                        _mm256_store_ps(wbp, sm8!(s0));
                        _mm256_store_ps(wbp.add(8), sm8!(s1));
                        let (mut a08, mut a18, mut a04_14) = (_mm256_setzero_ps(), _mm256_setzero_ps(), _mm256_setzero_ps());
                        accum_half8!(wbp, vbase, k, (a08, a18, a04_14, 0));
                        store_2q!(out_ptr, cs + a, q_off, a08, a18, a04_14);
                        a += 2;
                    }
                    while a < k {
                        let qa0 = qkv_ptr.add((cs + a) * 144 + q_off);
                        let s0 = dot_kt1!(kt, [(qa0, s0)]);
                        let (mut a8, mut a4) = (_mm256_setzero_ps(), _mm_setzero_ps());
                        accum_half8_1q!(a8, a4, sm8!(s0), vbase, k);
                        store_1q!(out_ptr, cs + a, q_off, a8, a4);
                        a += 1;
                    }
                }
                continue;
            }
            if k <= 16 {
                let mut kt0_buf = AlignedUninit::<{ D_HEAD * 8 }>::uninit();
                let mut kt1_buf = AlignedUninit::<{ D_HEAD * 8 }>::uninit();
                let (kt0, kt1) = (kt0_buf.as_mut_ptr(), kt1_buf.as_mut_ptr());
                let rem = k - 8;
                macro_rules! run_k16 {
                    ($full:tt, $cnt1:expr) => {{
                        let mask1 = if $full { _mm256_setzero_ps() } else { _mm256_castsi256_ps(_mm256_loadu_si256(TAIL_MASK8[rem].as_ptr() as *const __m256i)) };
                        macro_rules! sm16 { ($sa:expr, $sb:expr) => {{
                            let sb_m = if $full { $sb } else { _mm256_blendv_ps(neg_inf, $sb, mask1) };
                            let vmx = hmax_bcast_avx2(_mm256_max_ps($sa, sb_m));
                            let ea = exp2_nonpos_ps_avx2(_mm256_sub_ps($sa, vmx));
                            let eb_raw = exp2_nonpos_ps_avx2(_mm256_sub_ps(sb_m, vmx));
                            let eb = if $full { eb_raw } else { _mm256_and_ps(eb_raw, mask1) };
                            let inv = rcp_nr_avx2(hsum_bcast_avx2(_mm256_add_ps(ea, eb)));
                            (_mm256_mul_ps(ea, inv), _mm256_mul_ps(eb, inv))
                        }}; }
                        for h in 0..N_HEADS {
                            let (q_off, k_off, v_off) = (h * D_HEAD, D_MODEL + h * D_HEAD, 2 * D_MODEL + h * D_HEAD);
                            load_kt!(qkv_ptr, kt0, cs, 8, k_off);
                            load_kt!(qkv_ptr, kt1, cs + 8, $cnt1, k_off);
                            let vbase = qkv_ptr.add(cs * 144 + v_off);
                            let mut a = 0usize;
                            while a + 4 <= if $full { 16 } else { k } {
                                let qa0 = qkv_ptr.add((cs + a) * 144 + q_off);
                                let (qa1, qa2, qa3) = (qa0.add(144), qa0.add(288), qa0.add(432));
                                let ((s00, s01), (s10, s11), (s20, s21), (s30, s31)) = dot_kt2!(kt0, kt1, [(qa0, s00, s01), (qa1, s10, s11), (qa2, s20, s21), (qa3, s30, s31)]);
                                let (mut wa_buf, mut wb_buf) = (AlignedUninit::<32>::uninit(), AlignedUninit::<32>::uninit());
                                let (wap, wbp) = (wa_buf.as_mut_ptr(), wb_buf.as_mut_ptr());
                                let (w0a, w0b) = sm16!(s00, s01); _mm256_store_ps(wap, w0a); _mm256_store_ps(wbp, w0b);
                                let (w1a, w1b) = sm16!(s10, s11); _mm256_store_ps(wap.add(8), w1a); _mm256_store_ps(wbp.add(8), w1b);
                                let (w2a, w2b) = sm16!(s20, s21); _mm256_store_ps(wap.add(16), w2a); _mm256_store_ps(wbp.add(16), w2b);
                                let (w3a, w3b) = sm16!(s30, s31); _mm256_store_ps(wap.add(24), w3a); _mm256_store_ps(wbp.add(24), w3b);
                                let (mut a08, mut a18, mut a28, mut a38) = (_mm256_setzero_ps(), _mm256_setzero_ps(), _mm256_setzero_ps(), _mm256_setzero_ps());
                                let (mut a04_14, mut a24_34) = (_mm256_setzero_ps(), _mm256_setzero_ps());
                                accum_half8!(wap, vbase, 8, (a08, a18, a04_14, 0), (a28, a38, a24_34, 16));
                                accum_half8!(wbp, vbase.add(8 * 144), $cnt1, (a08, a18, a04_14, 0), (a28, a38, a24_34, 16));
                                store_2q!(out_ptr, cs + a, q_off, a08, a18, a04_14);
                                store_2q!(out_ptr, cs + a + 2, q_off, a28, a38, a24_34);
                                a += 4;
                            }
                            if !$full {
                                if a + 2 <= k {
                                    let qa0 = qkv_ptr.add((cs + a) * 144 + q_off);
                                    let qa1 = qa0.add(144);
                                    let ((s00, s01), (s10, s11)) = dot_kt2!(kt0, kt1, [(qa0, s00, s01), (qa1, s10, s11)]);
                                    let (mut wa2, mut wb2) = (AlignedUninit::<16>::uninit(), AlignedUninit::<16>::uninit());
                                    let (wap, wbp) = (wa2.as_mut_ptr(), wb2.as_mut_ptr());
                                    let (w0a, w0b) = sm16!(s00, s01); _mm256_store_ps(wap, w0a); _mm256_store_ps(wbp, w0b);
                                    let (w1a, w1b) = sm16!(s10, s11); _mm256_store_ps(wap.add(8), w1a); _mm256_store_ps(wbp.add(8), w1b);
                                    let (mut a08, mut a18, mut a04_14) = (_mm256_setzero_ps(), _mm256_setzero_ps(), _mm256_setzero_ps());
                                    accum_half8!(wap, vbase, 8, (a08, a18, a04_14, 0));
                                    accum_half8!(wbp, vbase.add(8 * 144), rem, (a08, a18, a04_14, 0));
                                    store_2q!(out_ptr, cs + a, q_off, a08, a18, a04_14);
                                    a += 2;
                                }
                                while a < k {
                                    let qa0 = qkv_ptr.add((cs + a) * 144 + q_off);
                                    let (sa, sb) = dot_kt2!(kt0, kt1, [(qa0, sa, sb)]);
                                    let (wa, wb) = sm16!(sa, sb);
                                    let (mut a8, mut a4) = (_mm256_setzero_ps(), _mm_setzero_ps());
                                    accum_half8_1q!(a8, a4, wa, vbase, 8);
                                    accum_half8_1q!(a8, a4, wb, vbase.add(8 * 144), rem);
                                    store_1q!(out_ptr, cs + a, q_off, a8, a4);
                                    a += 1;
                                }
                            }
                        }
                    }};
                }
                if k == 16 { run_k16!(true, 8); } else { run_k16!(false, rem); }
                continue;
            }

            // Synthetic k > 16 fallback (`RESIDUAL_MAX_CANDS == 16` guarantees k <= 16 on real inputs).
            super::set_attention_scalar(qkv, &[(cs_raw, ce_raw)], shift, out);
        }
    }

    /// Fused per-slot softmax + weighted pool (`h_win`, `w_xc`, optional `w_gc`) across all `n` slots,
    /// keeping `k <= 16` weights on stack (zero `sr -> p_rank` copy, zero `p_rank` reload, and skipping
    /// dead `p_rank` writes on the final hop when `WRITE_P == false`).
    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn pool_rank_and_summary_avx2<const HAS_G: bool, const WRITE_P: bool>(
        n: usize,
        slot_ranges: &[(usize, usize)],
        xc_sel_pad: &[f32],
        sr: &[f32],
        h_cur: &[f32],
        g_in: *const f32,
        p_rank: &mut [f32],
        gate_in: &mut [f32],
        k_l1p: &[f32; 17],
        k_iln: &[f32; 17],
    ) {
        let vlog2e = _mm256_set1_ps(LOG2E);
        let (sr_p, pr_p) = (sr.as_ptr(), p_rank.as_mut_ptr());
        let (hc_p, xs_p, gi_p) = (h_cur.as_ptr(), xc_sel_pad.as_ptr(), gate_in.as_mut_ptr());

        macro_rules! accum_ptr {
            ($wp:expr, $cs:expr, $k:expr, $hd:expr, $sr_out:expr) => {{
                let (mut h0, mut h1, mut h2, mut h3, mut h4, mut h5) = (
                    _mm256_setzero_ps(), _mm256_setzero_ps(), _mm256_setzero_ps(),
                    _mm256_setzero_ps(), _mm256_setzero_ps(), _mm256_setzero_ps(),
                );
                let (mut x0, mut x1) = (_mm256_setzero_ps(), _mm256_setzero_ps());
                let (mut g0, mut g1) = (0.0f32, 0.0f32);
                let mut hp = hc_p.add($cs * D_MODEL);
                let mut xp = xs_p.add($cs * 16);
                let mut gp = if HAS_G { g_in.add($cs * 10) } else { core::ptr::null() };
                for j in 0..$k {
                    let p = *$wp.add(j);
                    let vp = _mm256_set1_ps(p);
                    h0 = _mm256_fmadd_ps(vp, _mm256_loadu_ps(hp), h0);
                    h1 = _mm256_fmadd_ps(vp, _mm256_loadu_ps(hp.add(8)), h1);
                    h2 = _mm256_fmadd_ps(vp, _mm256_loadu_ps(hp.add(16)), h2);
                    h3 = _mm256_fmadd_ps(vp, _mm256_loadu_ps(hp.add(24)), h3);
                    h4 = _mm256_fmadd_ps(vp, _mm256_loadu_ps(hp.add(32)), h4);
                    h5 = _mm256_fmadd_ps(vp, _mm256_loadu_ps(hp.add(40)), h5);
                    x0 = _mm256_fmadd_ps(vp, _mm256_loadu_ps(xp), x0);
                    x1 = _mm256_fmadd_ps(vp, _mm256_loadu_ps(xp.add(8)), x1);
                    if HAS_G {
                        g0 += p * (*gp.add(6) + *gp.add(7));
                        g1 += p * (*gp.add(1) + *gp.add(8));
                        gp = gp.add(10);
                    }
                    hp = hp.add(D_MODEL);
                    xp = xp.add(16);
                }
                _mm256_storeu_ps($hd, h0); _mm256_storeu_ps($hd.add(8), h1); _mm256_storeu_ps($hd.add(16), h2);
                _mm256_storeu_ps($hd.add(24), h3); _mm256_storeu_ps($hd.add(32), h4); _mm256_storeu_ps($hd.add(40), h5);
                _mm256_storeu_ps($sr_out.add(5), x0);
                _mm256_storeu_ps($sr_out.add(13), x1);
                if HAS_G {
                    *$sr_out.add(18) = g0.clamp(0.0, 4.0) * 0.25;
                    *$sr_out.add(19) = g1.clamp(0.0, 4.0) * 0.25;
                } else {
                    *$sr_out.add(18) = 0.0;
                    *$sr_out.add(19) = 0.0;
                }
            }};
        }

        for i in 0..n {
            let (cs, ce) = slot_ranges[i];
            let k = ce - cs;
            let hd = gi_p.add(i * 128 + 48);
            let sr_out = hd.add(48);
            if k == 1 {
                if WRITE_P { *pr_p.add(cs) = 1.0; }
                core::ptr::copy_nonoverlapping(hc_p.add(cs * D_MODEL), hd, D_MODEL);
                *sr_out = k_l1p[1];
                *sr_out.add(1) = 1.0; *sr_out.add(2) = 1.0; *sr_out.add(3) = 1.0; *sr_out.add(4) = 0.0;
                let xsp = xs_p.add(cs * 16);
                _mm256_storeu_ps(sr_out.add(5), _mm256_loadu_ps(xsp));
                _mm256_storeu_ps(sr_out.add(13), _mm256_loadu_ps(xsp.add(8)));
                let (g0, g1) = if HAS_G { let r = g_in.add(cs * 10); (*r.add(6) + *r.add(7), *r.add(1) + *r.add(8)) } else { (0.0, 0.0) };
                *sr_out.add(18) = g0.clamp(0.0, 4.0) * 0.25;
                *sr_out.add(19) = g1.clamp(0.0, 4.0) * 0.25;
                continue;
            }
            if k == 2 {
                let diff = *sr_p.add(cs) - *sr_p.add(cs + 1);
                let ad = diff.abs();
                let denom = 1.0 + (-ad).exp();
                let p_hi = denom.recip();
                let p_lo = 1.0 - p_hi;
                let w2 = if diff >= 0.0 { [p_hi, p_lo] } else { [p_lo, p_hi] };
                if WRITE_P { *pr_p.add(cs) = w2[0]; *pr_p.add(cs + 1) = w2[1]; }
                let ent2 = if p_lo >= 1e-7 { denom.ln() + p_lo * ad }
                    else { -(p_hi.max(1e-7).ln() * p_hi + p_lo.max(1e-7).ln() * p_lo) };
                accum_ptr!(w2.as_ptr(), cs, 2usize, hd, sr_out);
                *sr_out = k_l1p[2];
                *sr_out.add(1) = 0.0;
                *sr_out.add(2) = p_hi;
                *sr_out.add(3) = p_hi - p_lo;
                *sr_out.add(4) = ent2.max(0.0) * k_iln[2];
                continue;
            }
            if k <= 16 {
                let (mut mx1, mut mx2) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
                for j in 0..k {
                    let v = *sr_p.add(cs + j);
                    if v >= mx1 { mx2 = mx1; mx1 = v; } else if v > mx2 { mx2 = v; }
                }
                let vmx = _mm256_set1_ps(mx1);
                let mut w_buf = AlignedUninit::<16>::uninit();
                let wb = w_buf.as_mut_ptr();
                let (denom, sum_e_dx, inv) = if k <= 8 {
                    let (e, dx) = exp2_tail_avx2(sr_p.add(cs), k, mx1, vmx, vlog2e);
                    let d0 = hsum_ps_avx2(e);
                    let s0 = hsum_ps_avx2(_mm256_mul_ps(e, dx));
                    let inv0 = d0.recip();
                    let w = _mm256_mul_ps(e, _mm256_set1_ps(inv0));
                    _mm256_store_ps(wb, w);
                    if WRITE_P {
                        let mut tmp = [0.0f32; 8];
                        _mm256_storeu_ps(tmp.as_mut_ptr(), w);
                        for j in 0..k { *pr_p.add(cs + j) = tmp[j]; }
                    }
                    (d0, s0, inv0)
                } else {
                    let dx0 = _mm256_sub_ps(_mm256_loadu_ps(sr_p.add(cs)), vmx);
                    let e0 = exp2_nonpos_ps_avx2(_mm256_mul_ps(dx0, vlog2e));
                    let rem = k - 8;
                    let (e1, dx1) = if rem == 8 {
                        let dx1 = _mm256_sub_ps(_mm256_loadu_ps(sr_p.add(cs + 8)), vmx);
                        (exp2_nonpos_ps_avx2(_mm256_mul_ps(dx1, vlog2e)), dx1)
                    } else {
                        exp2_tail_avx2(sr_p.add(cs + 8), rem, mx1, vmx, vlog2e)
                    };
                    let d0 = hsum_ps_avx2(_mm256_add_ps(e0, e1));
                    let s0 = hsum_ps_avx2(_mm256_fmadd_ps(e1, dx1, _mm256_mul_ps(e0, dx0)));
                    let inv0 = d0.recip();
                    let vinv = _mm256_set1_ps(inv0);
                    let (w0, w1) = (_mm256_mul_ps(e0, vinv), _mm256_mul_ps(e1, vinv));
                    _mm256_store_ps(wb, w0);
                    _mm256_store_ps(wb.add(8), w1);
                    if WRITE_P {
                        _mm256_storeu_ps(pr_p.add(cs), w0);
                        if rem == 8 {
                            _mm256_storeu_ps(pr_p.add(cs + 8), w1);
                        } else {
                            let mut tmp = [0.0f32; 8];
                            _mm256_storeu_ps(tmp.as_mut_ptr(), w1);
                            for j in 0..rem { *pr_p.add(cs + 8 + j) = tmp[j]; }
                        }
                    }
                    (d0, s0, inv0)
                };
                let top2 = (mx2 - mx1).exp() * inv;
                let ent = (denom.ln() - sum_e_dx * inv).max(0.0);
                accum_ptr!(wb, cs, k, hd, sr_out);
                *sr_out = k_l1p[k];
                *sr_out.add(1) = 0.0;
                *sr_out.add(2) = inv;
                *sr_out.add(3) = inv - top2;
                *sr_out.add(4) = ent * k_iln[k];
                continue;
            }
            let g_opt = if HAS_G { Some(core::slice::from_raw_parts(g_in, ce * 10)) } else { None };
            super::pool_k_ge3_scalar(sr, h_cur, xc_sel_pad, g_opt, cs, ce, p_rank, &mut gate_in[i * 128 + 48..i * 128 + 116]);
        }
    }

    /// Vectorized step-7 prediction calibration (`3 <= k <= 16` uses `exp2_ps_avx2` instead of scalar `.exp()`).
    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn calibrate_preds_avx2(
        doc: &super::ResidualDoc,
        weights: &super::CiteResWeights,
        order: &[u32],
        slot_ranges: &[(usize, usize)],
        sr: &[f32],
        z_g: &[f32],
        preds: &mut [super::SlotPrediction],
    ) {
        let sr_p = sr.as_ptr();
        for i in 0..order.len() {
            let oi = order[i] as usize;
            let s = &doc.slots[oi];
            let (cs, ce) = slot_ranges[i];
            let k = ce - cs;
            let knd = (s.kind as usize).min(2);
            let fb = (s.form_bucket as usize).min(8);
            let inv_t = weights.temp_k[knd];
            let zg = z_g[i];
            let (best_j, p1, margin) = if k == 1 {
                (0u16, 1.0f32, 1.0f32)
            } else if k == 2 {
                let p0 = super::sigmoid((*sr_p.add(cs) - *sr_p.add(cs + 1)) * inv_t);
                let p1v = 1.0 - p0;
                if p0 >= p1v { (0u16, p0, p0 - p1v) } else { (1u16, p1v, p1v - p0) }
            } else if k <= 16 {
                let (mut mx1, mut mx2, mut best_idx) = (f32::NEG_INFINITY, f32::NEG_INFINITY, 0usize);
                for j in 0..k {
                    let v = *sr_p.add(cs + j);
                    if v > mx1 { mx2 = mx1; mx1 = v; best_idx = j; } else if v > mx2 { mx2 = v; }
                }
                let vmx = _mm256_set1_ps(mx1);
                let vsc = _mm256_set1_ps(inv_t * LOG2E);
                let denom = if k <= 8 {
                    hsum_ps_avx2(exp2_tail_avx2(sr_p.add(cs), k, mx1, vmx, vsc).0)
                } else {
                    let e0 = exp2_nonpos_ps_avx2(_mm256_mul_ps(_mm256_sub_ps(_mm256_loadu_ps(sr_p.add(cs)), vmx), vsc));
                    let rem = k - 8;
                    let e1 = if rem == 8 {
                        exp2_nonpos_ps_avx2(_mm256_mul_ps(_mm256_sub_ps(_mm256_loadu_ps(sr_p.add(cs + 8)), vmx), vsc))
                    } else {
                        exp2_tail_avx2(sr_p.add(cs + 8), rem, mx1, vmx, vsc).0
                    };
                    hsum_ps_avx2(_mm256_add_ps(e0, e1))
                };
                let p1 = denom.recip();
                (best_idx as u16, p1, p1 - ((mx2 - mx1) * inv_t).exp() * p1)
            } else {
                super::calibrate_slot_scalar(&sr[cs..ce], inv_t)
            };
            let p_best = if knd == 2 { p1 } else {
                let [a, b] = weights.gate_kf[knd][fb];
                super::sigmoid(a * zg + b) * p1
            };
            preds[oi] = super::SlotPrediction { slot_id: s.slot_id, best_cand: Some(best_j), p_best, margin, z_gate: zg };
        }
    }
}

// ---------------------------------------------------------------------------
// Dispatch Wrappers & k=1 Fused SetAttentionBlock
// ---------------------------------------------------------------------------

macro_rules! dispatch_avx {
    ($avx:expr, $simd:expr, $scalar:expr) => {{
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        if $avx { return unsafe { $simd }; }
        let _ = $avx;
        $scalar
    }};
}

#[inline]
fn run_linear_out48_bias(avx: bool, x: &[f32], rows: usize, w: &PackedLinear, y: &mut [f32]) {
    dispatch_avx!(avx, avx2::linear_out48_bias_avx2(x, rows, w, y), linear_scalar(x, rows, w, y, false, false));
}

#[inline]
fn run_linear_k48_nobias<const OUT_DIM: usize, const ACC: bool>(avx: bool, x: &[f32], rows: usize, w: &PackedLinear, y: &mut [f32]) {
    dispatch_avx!(avx, avx2::linear_k48_nobias_avx2::<OUT_DIM, ACC>(x, rows, w, y), linear_scalar(x, rows, w, y, ACC, false));
}

#[inline]
fn run_layernorm<const APPLY_SILU: bool>(avx: bool, x: &[f32], rows: usize, ln: &LayerNorm, y: &mut [f32]) {
    dispatch_avx!(avx, avx2::layernorm_avx2::<APPLY_SILU>(x, rows, ln, y), layernorm_scalar(x, rows, ln, y, APPLY_SILU, None));
}

#[inline]
fn calibrate_slot_scalar(scores: &[f32], inv_t: f32) -> (u16, f32, f32) {
    let k = scores.len();
    if k == 1 { return (0u16, 1.0f32, 1.0f32); }
    if k == 2 {
        let p0 = sigmoid((scores[0] - scores[1]) * inv_t);
        let p1v = 1.0 - p0;
        return if p0 >= p1v { (0u16, p0, p0 - p1v) } else { (1u16, p1v, p1v - p0) };
    }
    let (mut mx1, mut mx2, mut best_idx) = (f32::NEG_INFINITY, f32::NEG_INFINITY, 0usize);
    for (j, &v) in scores.iter().enumerate() {
        if v > mx1 { mx2 = mx1; mx1 = v; best_idx = j; } else if v > mx2 { mx2 = v; }
    }
    let mut denom = 0.0f32;
    for &v in scores { denom += ((v - mx1) * inv_t).exp(); }
    let p1 = denom.recip();
    (best_idx as u16, p1, p1 - ((mx2 - mx1) * inv_t).exp() * p1)
}

fn run_calibrate_preds(
    avx: bool,
    doc: &ResidualDoc,
    weights: &CiteResWeights,
    order: &[u32],
    slot_ranges: &[(usize, usize)],
    sr: &[f32],
    z_g: &[f32],
    preds: &mut [SlotPrediction],
) {
    dispatch_avx!(
        avx,
        avx2::calibrate_preds_avx2(doc, weights, order, slot_ranges, sr, z_g, preds),
        for i in 0..order.len() {
            let oi = order[i] as usize;
            let s = &doc.slots[oi];
            let (cs, ce) = slot_ranges[i];
            let knd = (s.kind as usize).min(2);
            let fb = (s.form_bucket as usize).min(8);
            let (best_j, p1, margin) = calibrate_slot_scalar(&sr[cs..ce], weights.temp_k[knd]);
            let p_best = if knd == 2 { p1 } else {
                let [a, b] = weights.gate_kf[knd][fb];
                sigmoid(a * z_g[i] + b) * p1
            };
            preds[oi] = SlotPrediction { slot_id: s.slot_id, best_cand: Some(best_j), p_best, margin, z_gate: z_g[i] };
        }
    );
}

#[inline]
fn run_f32_head(avx: bool, x: &[f32], rows: usize, head: &F32Head, y: &mut [f32]) {
    dispatch_avx!(avx, avx2::f32_head_avx2(x, rows, head, y), f32_head_scalar(x, rows, head, y, false));
}

#[inline]
fn run_set_attention(avx: bool, qkv: &[f32], slot_ranges: &[(usize, usize)], shift: usize, out: &mut [f32]) {
    dispatch_avx!(avx, avx2::set_attention_avx2(qkv, slot_ranges, shift, out), set_attention_scalar(qkv, slot_ranges, shift, out));
}

#[inline]
fn run_c_enc_sparse(
    avx: bool,
    doc: &ResidualDoc,
    order: &[u32],
    slot_ranges: &[(usize, usize)],
    hm_base: &[f32],
    weights: &CiteResWeights,
    h1: &mut [f32],
    xc_sel_pad: &mut [f32],
    auth_ids: &mut [u32],
) {
    dispatch_avx!(
        avx,
        avx2::c_enc_sparse_avx2(
            doc, order, slot_ranges, hm_base, &weights.c_enc_xc, &weights.c_enc_ln0,
            &weights.xc_sel_cols, h1, xc_sel_pad, auth_ids,
        ),
        {
            let cols = &weights.xc_sel_cols;
            for (i, &oi) in order.iter().enumerate() {
                let s = &doc.slots[oi as usize];
                let (cs, _) = slot_ranges[i];
                let base = &hm_base[i * D_MODEL..(i + 1) * D_MODEL];
                for (j, cand) in s.cands.iter().enumerate() {
                    let c = cs + j;
                    sparse_km48_ln_silu_scalar(&cand.feats, &weights.c_enc_xc, &weights.c_enc_ln0, base, &mut h1[c * D_MODEL..(c + 1) * D_MODEL]);
                    let xs = &mut xc_sel_pad[c * 16..(c + 1) * 16];
                    for u in 0..XC_SEL_LEN { xs[u] = cand.feats[cols[u]]; }
                    xs[13] = 0.0; xs[14] = 0.0; xs[15] = 0.0;
                    auth_ids[c] = cand.auth_id;
                }
            }
        }
    );
}

#[inline]
fn run_g_proj_fused(avx: bool, g_in: &[f32], h1: &[f32], rows: usize, w: &PackedLinear, ln: &LayerNorm, out: &mut [f32]) {
    dispatch_avx!(avx, avx2::g_proj_fused_avx2(g_in, h1, rows, w, ln, out), {
        let mut ln_s = vec![0.0f32; rows * D_MODEL];
        linear_scalar(g_in, rows, w, &mut ln_s, false, false);
        layernorm_scalar(&ln_s, rows, ln, out, true, Some(h1));
    });
}

#[inline]
fn run_ln1p_g_in_inplace(avx: bool, slice: &mut [f32]) {
    dispatch_avx!(avx, avx2::ln1p_g_in_inplace_avx2(slice), {
        for (idx, v) in slice.iter_mut().enumerate() {
            let lv = if *v > 0.0 { v.ln_1p() } else { 0.0 };
            *v = if idx % 10 == 8 { lv * 0.25 } else { lv };
        }
    });
}

#[inline]
fn run_gate_mlp_fused(avx: bool, gate_in: &[f32], rows: usize, w: &PackedLinear, ln: &LayerNorm, head: &F32Head, z_out: &mut [f32]) {
    dispatch_avx!(avx, avx2::gate_mlp_fused_avx2(gate_in, rows, w, ln, head, z_out), {
        let mut tmp = vec![0.0f32; rows * GATE_HIDDEN];
        let mut h_buf = vec![0.0f32; rows * GATE_HIDDEN];
        linear_scalar(gate_in, rows, w, &mut tmp, false, false);
        layernorm_scalar(&tmp, rows, ln, &mut h_buf, true, None);
        f32_head_scalar(&h_buf, rows, head, z_out, false);
    });
}

#[inline]
fn run_ffn_fused(
    avx: bool, h: &mut [f32], rows: usize, blk: &SetAttnWeights,
    rank_head: Option<(&F32Head, Option<&[f32]>, &mut [f32])>,
) {
    dispatch_avx!(avx, avx2::ffn_fused_avx2(h, rows, blk, rank_head), {
        let mut x_buf = [0.0f32; FFN_CHUNK * D_MODEL];
        let mut m_buf = [0.0f32; FFN_CHUNK * 2 * D_MODEL];
        let mut base = 0usize;
        let mut rh = rank_head;
        while base < rows {
            let rem = (rows - base).min(FFN_CHUNK);
            let hs = &mut h[base * D_MODEL..(base + rem) * D_MODEL];
            layernorm_scalar(hs, rem, &blk.ln2, &mut x_buf[..rem * D_MODEL], false, None);
            linear_scalar(&x_buf[..rem * D_MODEL], rem, &blk.ff1, &mut m_buf[..rem * 2 * D_MODEL], false, true);
            linear_scalar(&m_buf[..rem * 2 * D_MODEL], rem, &blk.ff2, hs, true, false);
            if let Some((head, s1_opt, ref mut dst_all)) = rh {
                let dst = &mut dst_all[base..base + rem];
                let accumulate = if let Some(s1) = s1_opt { dst.copy_from_slice(&s1[base..base + rem]); true } else { false };
                f32_head_scalar(hs, rem, head, dst, accumulate);
            }
            base += rem;
        }
    });
}

/// `SetAttentionBlock` exploiting exact `k == 1` contiguous partitioning (`W_ov = W_proj @ W_v`),
/// L1/L2-resident slot-grouped `ln1 -> qkv -> attn -> proj` chunking (`<=64` rows, zero `qkv`/`attn_out`
/// scratch buffers!), zero-stall packed-tail 4-query attention, and L1D-resident fused FFN.
fn run_set_attn_block<const PROFILED: bool>(
    avx: bool,
    blk: &SetAttnWeights,
    h: &mut [f32],
    m: usize,
    m1_end: usize,
    slot_ranges: &[(usize, usize)],
    rank_head: Option<(&F32Head, Option<&[f32]>, &mut [f32])>,
    mut prof_gemm_attn: Option<(&mut f64, &mut f64)>,
) {
    {
        let mut io_buf = AlignedUninit::<{ QKV_CAP * D_MODEL }>::uninit();
        let mut qkv_buf = AlignedUninit::<{ QKV_CAP * 3 * D_MODEL }>::uninit();

        // 1. `k == 1` partition: chunked L1D-resident `ln1 -> w_ov` (zero attention!)
        if m1_end > 0 {
            let t0 = (PROFILED && prof_gemm_attn.is_some()).then(std::time::Instant::now);
            let mut base = 0usize;
            while base < m1_end {
                let rem = (m1_end - base).min(QKV_CAP);
                let hs = &mut h[base * D_MODEL..(base + rem) * D_MODEL];
                let ln_s = unsafe { io_buf.as_mut_slice(rem * D_MODEL) };
                run_layernorm::<false>(avx, hs, rem, &blk.ln1, ln_s);
                run_linear_k48_nobias::<48, true>(avx, ln_s, rem, &blk.w_ov, hs);
                base += rem;
            }
            if let (Some(t), Some((tg, _))) = (t0, prof_gemm_attn.as_mut()) { **tg += t.elapsed().as_secs_f64(); }
        }

        // 2. `k >= 2` partition: exact slot-boundary groups `<= QKV_CAP`; reuse `io_buf` for `ln1` and `attn_out` (48 KiB total!).
        let mut si = m1_end;
        let ns = slot_ranges.len();
        let (mut io_cold, mut qkv_cold) = (Vec::new(), Vec::new());
        while si < ns {
            let cs0 = slot_ranges[si].0;
            let mut sj = si + 1;
            while sj < ns && slot_ranges[sj].1 - cs0 <= QKV_CAP { sj += 1; }
            let rows = slot_ranges[sj - 1].1 - cs0;
            let hs = &mut h[cs0 * D_MODEL..(cs0 + rows) * D_MODEL];
            let (io_s, qkv_s) = if rows <= QKV_CAP {
                unsafe { (io_buf.as_mut_slice(rows * D_MODEL), qkv_buf.as_mut_slice(rows * 3 * D_MODEL)) }
            } else {
                io_cold.resize(rows * D_MODEL, 0.0);
                qkv_cold.resize(rows * 3 * D_MODEL, 0.0);
                (&mut io_cold[..rows * D_MODEL], &mut qkv_cold[..rows * 3 * D_MODEL])
            };

            let t0 = (PROFILED && prof_gemm_attn.is_some()).then(std::time::Instant::now);
            run_layernorm::<false>(avx, hs, rows, &blk.ln1, io_s);
            run_linear_k48_nobias::<144, false>(avx, io_s, rows, &blk.qkv, qkv_s);
            if let (Some(t), Some((tg, _))) = (t0, prof_gemm_attn.as_mut()) { **tg += t.elapsed().as_secs_f64(); }

            let t1 = (PROFILED && prof_gemm_attn.is_some()).then(std::time::Instant::now);
            run_set_attention(avx, qkv_s, &slot_ranges[si..sj], cs0, io_s);
            if let (Some(t), Some((_, ta))) = (t1, prof_gemm_attn.as_mut()) { **ta += t.elapsed().as_secs_f64(); }

            let t2 = (PROFILED && prof_gemm_attn.is_some()).then(std::time::Instant::now);
            run_linear_k48_nobias::<48, true>(avx, io_s, rows, &blk.proj, hs);
            if let (Some(t), Some((tg, _))) = (t2, prof_gemm_attn.as_mut()) { **tg += t.elapsed().as_secs_f64(); }

            si = sj;
        }
    }

    // 3. Full-doc L1D-resident fused FFN (no slot-boundary fragmentation!)
    let t3 = (PROFILED && prof_gemm_attn.is_some()).then(std::time::Instant::now);
    run_ffn_fused(avx, h, m, blk, rank_head);
    if let (Some(t), Some((tg, _))) = (t3, prof_gemm_attn.as_mut()) { **tg += t.elapsed().as_secs_f64(); }
}

// ---------------------------------------------------------------------------
// Multiplicity-Pruned Document-Graph Indexing, LOO Pooling & Forward Pass
// ---------------------------------------------------------------------------

trait GraphIdx: Copy + Default {
    fn from_u32(v: u32) -> Self;
    fn as_usize(self) -> usize;
    fn nz(self) -> bool;
}
impl GraphIdx for u16 {
    #[inline(always)] fn from_u32(v: u32) -> Self { v as u16 }
    #[inline(always)] fn as_usize(self) -> usize { usize::from(self) }
    #[inline(always)] fn nz(self) -> bool { self != 0 }
}
impl GraphIdx for u32 {
    #[inline(always)] fn from_u32(v: u32) -> Self { v }
    #[inline(always)] fn as_usize(self) -> usize { self as usize }
    #[inline(always)] fn nz(self) -> bool { self != 0 }
}

fn precompute_graph_indices(doc: &ResidualDoc, m: usize, scratch: &mut ResKernelScratch) {
    #[cold]
    #[inline(never)]
    fn wide(doc: &ResidualDoc, m: usize, scratch: &mut ResKernelScratch) {
        let mut buf = core::mem::take(&mut scratch.g_idx_wide);
        precompute_graph_indices_impl(doc, m, scratch, &mut buf);
        scratch.g_idx_wide = buf;
    }
    if m < u16::MAX as usize {
        let mut buf = core::mem::take(&mut scratch.g_idx);
        precompute_graph_indices_impl(doc, m, scratch, &mut buf);
        scratch.g_idx = buf;
    } else {
        wide(doc, m, scratch);
    }
}

fn precompute_graph_indices_impl<T: GraphIdx>(doc: &ResidualDoc, m: usize, scratch: &mut ResKernelScratch, g_idx: &mut Vec<[T; 8]>) {
    let mut max_sent = doc.n_sents as usize;
    let mut max_para = doc.n_paras as usize;
    let mut max_term = doc.n_terms as usize;
    for s in &doc.slots {
        max_sent = max_sent.max(s.sent_id as usize + 1);
        max_para = max_para.max(s.para_id as usize + 1);
        max_term = max_term.max(s.term_id as usize + 1);
    }
    scratch.sent_cnt_vec.clear(); scratch.sent_cnt_vec.resize(max_sent.max(1), 0);
    scratch.para_id_map.clear(); scratch.para_id_map.resize(max_para.max(1) + 1, u32::MAX);
    scratch.term_id_map.clear(); scratch.term_id_map.resize(max_term.max(1), 0);

    clear_fx_map(&mut scratch.note_cnt_map); clear_fx_map(&mut scratch.quote_cnt_map); clear_fx_map(&mut scratch.run_cnt_map);
    clear_fx_map(&mut scratch.sent_map); clear_fx_map(&mut scratch.para_map); clear_fx_map(&mut scratch.note_map);
    clear_fx_map(&mut scratch.quote_map); clear_fx_map(&mut scratch.term_map); clear_fx_map(&mut scratch.run_map);

    let n = scratch.order.len();
    scratch.para_dense.clear(); scratch.para_dense.resize(n, 0);
    scratch.term_dense.clear(); scratch.term_dense.resize(n, 0);
    scratch.para_cnt.clear();
    scratch.term_cnt.clear(); scratch.term_cnt.push(0);
    g_idx.clear(); g_idx.resize(m, [T::default(); 8]);

    let (mut n_pd, mut n_td) = (0u32, 1u32);
    for i in 0..n {
        let slot = &doc.slots[scratch.order[i] as usize];
        let (sid, pid, tid) = (slot.sent_id as usize, slot.para_id as usize, slot.term_id as usize);
        scratch.sent_cnt_vec[sid] += 1;
        if tid > 0 {
            let mut td = scratch.term_id_map[tid];
            if td == 0 { td = n_td; n_td += 1; scratch.term_id_map[tid] = td; scratch.term_cnt.push(0); }
            scratch.term_dense[i] = td;
            scratch.term_cnt[td as usize] += 1;
        }
        let mut pd = scratch.para_id_map[pid];
        if pd == u32::MAX { pd = n_pd; n_pd += 1; scratch.para_id_map[pid] = pd; scratch.para_cnt.push(0); }
        scratch.para_dense[i] = pd;
        scratch.para_cnt[pd as usize] += 1;
        if slot.note_id >= 0 { *scratch.note_cnt_map.entry(slot.note_id as u32).or_insert(0) += 1; }
        if slot.quote_id >= 0 { *scratch.quote_cnt_map.entry(slot.quote_id as u32).or_insert(0) += 1; }
        if slot.pin_run_id > 0 { *scratch.run_cnt_map.entry(slot.pin_run_id).or_insert(0) += 1; }
    }

    let (mut n_sent, mut n_para, mut n_note, mut n_quote, mut n_term, mut n_run) = (1u32, 1u32, 1u32, 1u32, 1u32, 1u32);
    #[inline(always)]
    fn intern(map: &mut FxMap<u64, u32>, counter: &mut u32, key: u64) -> u32 {
        *map.entry(key).or_insert_with(|| { let id = *counter; *counter += 1; id })
    }

    for i in 0..n {
        let slot = &doc.slots[scratch.order[i] as usize];
        let (cs, ce) = scratch.slot_ranges[i];
        let pid = slot.para_id as usize;
        let act_sent = scratch.sent_cnt_vec[slot.sent_id as usize] > 1;
        let act_para = scratch.para_cnt[scratch.para_dense[i] as usize] > 1 || scratch.para_id_map[pid + 1] != u32::MAX;
        let act_note = slot.note_id >= 0 && (scratch.note_cnt_map.get(&(slot.note_id as u32)).copied().unwrap_or(0) > 1
            || scratch.note_cnt_map.contains_key(&((slot.note_id as u32) + 1)));
        let act_quote = slot.quote_id >= 0 && scratch.quote_cnt_map.get(&(slot.quote_id as u32)).copied().unwrap_or(0) > 1;
        let act_term = scratch.term_cnt[scratch.term_dense[i] as usize] > 1;
        let act_run = slot.pin_run_id > 0 && scratch.run_cnt_map.get(&slot.pin_run_id).copied().unwrap_or(0) > 1;
        if !(act_sent || act_para || act_note || act_quote || act_term || act_run) { continue; }
        for c in cs..ce {
            let aid = scratch.auth_ids[c];
            let gi = &mut g_idx[c];
            if act_sent { gi[0] = T::from_u32(intern(&mut scratch.sent_map, &mut n_sent, pack_pair(slot.sent_id, aid))); }
            if act_para { gi[1] = T::from_u32(intern(&mut scratch.para_map, &mut n_para, pack_pair(slot.para_id, aid))); }
            if act_note { gi[3] = T::from_u32(intern(&mut scratch.note_map, &mut n_note, pack_pair(slot.note_id as u32, aid))); }
            if act_quote { gi[5] = T::from_u32(intern(&mut scratch.quote_map, &mut n_quote, pack_pair(slot.quote_id as u32, aid))); }
            if act_term { gi[6] = T::from_u32(intern(&mut scratch.term_map, &mut n_term, pack_pair(slot.term_id, aid))); }
            if act_run { gi[7] = T::from_u32(intern(&mut scratch.run_map, &mut n_run, pack_pair(slot.pin_run_id, aid))); }
        }
    }
    for i in 0..n {
        let slot = &doc.slots[scratch.order[i] as usize];
        let (cs, ce) = scratch.slot_ranges[i];
        let check_pp = slot.para_id > 0 && scratch.para_id_map[slot.para_id as usize - 1] != u32::MAX;
        let check_np = slot.note_id >= 1 && scratch.note_cnt_map.contains_key(&((slot.note_id - 1) as u32));
        if !check_pp && !check_np { continue; }
        for c in cs..ce {
            let aid = scratch.auth_ids[c];
            if check_pp { if let Some(&idx) = scratch.para_map.get(&pack_pair(slot.para_id - 1, aid)) { g_idx[c][2] = T::from_u32(idx); } }
            if check_np { if let Some(&idx) = scratch.note_map.get(&pack_pair((slot.note_id - 1) as u32, aid)) { g_idx[c][4] = T::from_u32(idx); } }
        }
    }
    scratch.g_n_pairs = [n_sent as usize, n_para as usize, n_note as usize, n_quote as usize, n_term as usize, n_run as usize];
    scratch.n_paras_dense = (n_pd as usize).max(1);
    scratch.n_terms_dense = n_td as usize;
}

fn build_graph_cand_feats(avx: bool, n_auths: usize, m: usize, scratch: &mut ResKernelScratch) {
    #[cold]
    #[inline(never)]
    fn wide(avx: bool, n_auths: usize, m: usize, scratch: &mut ResKernelScratch) {
        let g_idx = core::mem::take(&mut scratch.g_idx_wide);
        build_graph_cand_feats_impl(avx, n_auths, m, scratch, &g_idx);
        scratch.g_idx_wide = g_idx;
    }
    if m < u16::MAX as usize {
        let g_idx = core::mem::take(&mut scratch.g_idx);
        build_graph_cand_feats_impl(avx, n_auths, m, scratch, &g_idx);
        scratch.g_idx = g_idx;
    } else {
        wide(avx, n_auths, m, scratch);
    }
}

fn build_graph_cand_feats_impl<T: GraphIdx>(avx: bool, n_auths: usize, m: usize, scratch: &mut ResKernelScratch, g_idx: &[[T; 8]]) {
    let [n_sent, n_para, n_note, n_quote, n_term, n_run] = scratch.g_n_pairs;
    let n = scratch.order.len();

    scratch.g_tab.clear();
    scratch.g_tab.resize(n_sent + n_para + n_note + n_quote + n_term + n_run, 0.0);
    let (t_sent, rest) = scratch.g_tab.split_at_mut(n_sent);
    let (t_para, rest) = rest.split_at_mut(n_para);
    let (t_note, rest) = rest.split_at_mut(n_note);
    let (t_quote, rest) = rest.split_at_mut(n_quote);
    let (t_term, t_run) = rest.split_at_mut(n_term);
    scratch.doc_tot.clear(); scratch.doc_tot.resize(n_auths, 0.0);
    scratch.para_slot_tot.clear(); scratch.para_slot_tot.resize(scratch.n_paras_dense, 0.0);

    for i in 0..n {
        let (cs, ce) = scratch.slot_ranges[i];
        let pg = scratch.p_g[i];
        scratch.para_slot_tot[scratch.para_dense[i] as usize] += pg;
        for c in cs..ce {
            let pj = pg * scratch.p_rank[c];
            let aid = scratch.auth_ids[c] as usize;
            if aid < n_auths { scratch.doc_tot[aid] += pj; }
            let gi = g_idx[c];
            if gi[0].nz() { t_sent[gi[0].as_usize()] += pj; }
            if gi[1].nz() { t_para[gi[1].as_usize()] += pj; }
            if gi[3].nz() { t_note[gi[3].as_usize()] += pj; }
            if gi[5].nz() { t_quote[gi[5].as_usize()] += pj; }
            if gi[6].nz() { t_term[gi[6].as_usize()] += pj; }
            if gi[7].nz() { t_run[gi[7].as_usize()] += pj; }
        }
    }

    #[inline(always)]
    fn loo<T: GraphIdx>(tab: &[f32], idx: T, pj: f32) -> f32 {
        if idx.nz() { (tab[idx.as_usize()] - pj).max(0.0) } else { 0.0 }
    }
    #[inline(always)]
    fn get_opt<T: GraphIdx>(tab: &[f32], idx: T) -> f32 {
        if idx.nz() { tab[idx.as_usize()] } else { 0.0 }
    }

    let mut flush_c = 0usize;
    for i in 0..n {
        let (cs, ce) = scratch.slot_ranges[i];
        let pg = scratch.p_g[i];
        let p_tot_val = scratch.para_slot_tot[scratch.para_dense[i] as usize];
        for c in cs..ce {
            let pj = pg * scratch.p_rank[c];
            let gi = g_idx[c];
            let aid = scratch.auth_ids[c] as usize;
            let g_para = loo(t_para, gi[1], pj);
            let g_doc = if aid < n_auths { (scratch.doc_tot[aid] - pj).max(0.0) } else { 0.0 };

            let out = &mut scratch.g_in[c * 10..c * 10 + 10];
            out[0] = loo(t_sent, gi[0], pj);
            out[1] = g_para;
            out[2] = get_opt(t_para, gi[2]);
            out[3] = loo(t_note, gi[3], pj);
            out[4] = get_opt(t_note, gi[4]);
            out[5] = loo(t_quote, gi[5], pj);
            out[6] = loo(t_term, gi[6], pj);
            out[7] = loo(t_run, gi[7], pj);
            out[8] = g_doc;
            out[9] = (p_tot_val - pg - g_para).max(0.0);
        }
        if ce - flush_c >= 128 {
            let end_c = ce & !3;
            run_ln1p_g_in_inplace(avx, &mut scratch.g_in[flush_c * 10..end_c * 10]);
            flush_c = end_c;
        }
    }
    if flush_c < m {
        run_ln1p_g_in_inplace(avx, &mut scratch.g_in[flush_c * 10..m * 10]);
    }
}

fn compute_1d_loo_means(n: usize, copy_id_e: bool, scratch: &mut ResKernelScratch) {
    // `para_slot_tot` is already summed in `build_graph_cand_feats` (same `p_g`),
    // and `para_cnt` / `term_cnt` are precomputed once in `precompute_graph_indices`.
    scratch.term_slot_tot.clear(); scratch.term_slot_tot.resize(scratch.n_terms_dense, 0.0);
    for i in 0..n {
        let td = scratch.term_dense[i] as usize;
        if td > 0 { scratch.term_slot_tot[td] += scratch.p_g[i]; }
    }
    for i in 0..n {
        let pg = scratch.p_g[i];
        let pd = scratch.para_dense[i] as usize;
        let g_para = (scratch.para_slot_tot[pd] - pg).max(0.0) / (scratch.para_cnt[pd].saturating_sub(1).max(1) as f32);
        let td = scratch.term_dense[i] as usize;
        let g_term = if td > 0 {
            (scratch.term_slot_tot[td] - pg).max(0.0) / (scratch.term_cnt[td].saturating_sub(1).max(1) as f32)
        } else { 0.0 };
        let gi = &mut scratch.gate_in[i * 128..(i + 1) * 128];
        if copy_id_e { gi[118..128].copy_from_slice(&scratch.id_e[i * 10..i * 10 + 10]); }
        gi[116] = g_term;
        gi[117] = g_para;
    }
}

#[inline]
fn k_log_lut() -> &'static ([f32; 17], [f32; 17]) {
    static LUT: std::sync::OnceLock<([f32; 17], [f32; 17])> = std::sync::OnceLock::new();
    LUT.get_or_init(|| {
        let (mut l1p, mut iln) = ([0.0f32; 17], [0.0f32; 17]);
        for k in 1..=16usize {
            let kf = k as f32;
            l1p[k] = kf.ln_1p() / 3.0;
            iln[k] = (kf + 1.0).ln().recip();
        }
        (l1p, iln)
    })
}

#[cold]
#[inline(never)]
fn pool_k_ge3_scalar(
    sr: &[f32], h_cur: &[f32], xc_sel_pad: &[f32], g_in: Option<&[f32]>,
    cs: usize, ce: usize, p_rank: &mut [f32], dst: &mut [f32],
) {
    let (mut mx1, mut mx2) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
    for c in cs..ce {
        let v = sr[c];
        p_rank[c] = v;
        if v >= mx1 { mx2 = mx1; mx1 = v; } else if v > mx2 { mx2 = v; }
    }
    let (denom, sum_e_dx) = softmax_inplace_scalar(&mut p_rank[cs..ce], mx1);
    let inv = denom.recip();
    let (hw, sro) = dst.split_at_mut(48);
    let (mut w_xc, mut w_gc) = ([0.0f32; 16], [0.0f32; 2]);
    weighted_pool48_xc16_scalar(h_cur, xc_sel_pad, p_rank, g_in, cs, ce, hw, &mut w_xc, &mut w_gc);
    let kf = (ce - cs) as f32;
    sro[0] = kf.ln_1p() / 3.0; sro[1] = 0.0; sro[2] = inv;
    sro[3] = inv - (mx2 - mx1).exp() * inv;
    sro[4] = (denom.ln() - sum_e_dx * inv).max(0.0) * (kf + 1.0).ln().recip();
    sro[5..18].copy_from_slice(&w_xc[..13]);
    sro[18] = w_gc[0].clamp(0.0, 4.0) * 0.25;
    sro[19] = w_gc[1].clamp(0.0, 4.0) * 0.25;
}

fn pool_rank_and_summary(
    avx: bool,
    n: usize,
    slot_ranges: &[(usize, usize)],
    xc_sel_pad: &[f32],
    sr: &[f32],
    h_cur: &[f32],
    g_in: Option<&[f32]>,
    write_p_rank: bool,
    p_rank: &mut [f32],
    gate_in: &mut [f32],
) {
    let (k_l1p, k_iln) = k_log_lut();
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    if avx {
        unsafe {
            match (g_in, write_p_rank) {
                (Some(gp), true) => avx2::pool_rank_and_summary_avx2::<true, true>(n, slot_ranges, xc_sel_pad, sr, h_cur, gp.as_ptr(), p_rank, gate_in, k_l1p, k_iln),
                (Some(gp), false) => avx2::pool_rank_and_summary_avx2::<true, false>(n, slot_ranges, xc_sel_pad, sr, h_cur, gp.as_ptr(), p_rank, gate_in, k_l1p, k_iln),
                (None, _) => avx2::pool_rank_and_summary_avx2::<false, true>(n, slot_ranges, xc_sel_pad, sr, h_cur, core::ptr::null(), p_rank, gate_in, k_l1p, k_iln),
            }
        }
        return;
    }
    let _ = avx;
    for i in 0..n {
        let (cs, ce) = slot_ranges[i];
        let k = ce - cs;
        let gi = &mut gate_in[i * 128..(i + 1) * 128];
        if k >= 3 {
            pool_k_ge3_scalar(sr, h_cur, xc_sel_pad, g_in, cs, ce, p_rank, &mut gi[48..116]);
            continue;
        }
        let (_, rest) = gi.split_at_mut(48);
        let (hw, s_rest) = rest.split_at_mut(48);
        let sr_out = &mut s_rest[..20];
        if k == 1 {
            if write_p_rank { p_rank[cs] = 1.0; }
            hw.copy_from_slice(&h_cur[cs * D_MODEL..(cs + 1) * D_MODEL]);
            sr_out[0] = k_l1p[1];
            sr_out[1] = 1.0; sr_out[2] = 1.0; sr_out[3] = 1.0; sr_out[4] = 0.0;
            sr_out[5..18].copy_from_slice(&xc_sel_pad[cs * 16..cs * 16 + 13]);
            let (g0, g1) = g_in.map_or((0.0, 0.0), |gp| { let r = &gp[cs * 10..cs * 10 + 10]; (r[6] + r[7], r[1] + r[8]) });
            sr_out[18] = g0.clamp(0.0, 4.0) * 0.25;
            sr_out[19] = g1.clamp(0.0, 4.0) * 0.25;
            continue;
        }

        let diff = sr[cs] - sr[cs + 1];
        let ad = diff.abs();
        let denom = 1.0 + (-ad).exp();
        let p_hi = denom.recip();
        let p_lo = 1.0 - p_hi;
        if diff >= 0.0 { p_rank[cs] = p_hi; p_rank[cs + 1] = p_lo; }
        else { p_rank[cs] = p_lo; p_rank[cs + 1] = p_hi; }
        let ent2 = if p_lo >= 1e-7 { denom.ln() + p_lo * ad }
            else { -(p_hi.max(1e-7).ln() * p_hi + p_lo.max(1e-7).ln() * p_lo) };
        let mut w_xc = [0.0f32; 16];
        let mut w_gc = [0.0f32; 2];
        weighted_pool48_xc16_scalar(h_cur, xc_sel_pad, p_rank, g_in, cs, ce, hw, &mut w_xc, &mut w_gc);
        sr_out[0] = k_l1p[2];
        sr_out[1] = 0.0;
        sr_out[2] = p_hi;
        sr_out[3] = p_hi - p_lo;
        sr_out[4] = ent2.max(0.0) * k_iln[2];
        sr_out[5..18].copy_from_slice(&w_xc[..13]);
        sr_out[18] = w_gc[0].clamp(0.0, 4.0) * 0.25;
        sr_out[19] = w_gc[1].clamp(0.0, 4.0) * 0.25;
    }
}

#[inline]
fn softmax_inplace_scalar(buf: &mut [f32], mx: f32) -> (f32, f32) {
    let (mut denom, mut sum_e_dx) = (0.0f32, 0.0f32);
    for v in buf.iter_mut() {
        let dx = *v - mx;
        let e = dx.exp();
        *v = e;
        denom += e;
        sum_e_dx += e * dx;
    }
    let inv = denom.recip();
    for v in buf.iter_mut() { *v *= inv; }
    (denom, sum_e_dx)
}

#[inline]
fn weighted_pool48_xc16_scalar(
    h_cur: &[f32],
    xc_sel_pad: &[f32],
    p_rank: &[f32],
    g_in: Option<&[f32]>,
    cs: usize,
    ce: usize,
    hw: &mut [f32],
    w_xc: &mut [f32; 16],
    w_gc: &mut [f32; 2],
) {
    hw.fill(0.0);
    for c in cs..ce {
        let p = p_rank[c];
        let hc = &h_cur[c * D_MODEL..(c + 1) * D_MODEL];
        for d in 0..D_MODEL { hw[d] += p * hc[d]; }
        let xs = &xc_sel_pad[c * 16..c * 16 + 13];
        for u in 0..13 { w_xc[u] += p * xs[u]; }
        if let Some(gp) = g_in {
            let gr = &gp[c * 10..c * 10 + 10];
            w_gc[0] += p * (gr[6] + gr[7]);
            w_gc[1] += p * (gr[1] + gr[8]);
        }
    }
}

/// Score all residual slots in `doc` using `weights` and return calibrated per-slot predictions.
pub fn score_doc<'a>(
    weights: &CiteResWeights,
    doc: &ResidualDoc,
    mode: SimdMode,
    scratch: &'a mut ResKernelScratch,
) -> &'a [SlotPrediction] {
    score_doc_inner::<false>(weights, doc, mode, scratch, None)
}

#[doc(hidden)]
pub fn score_doc_profiled<'a>(
    weights: &CiteResWeights,
    doc: &ResidualDoc,
    mode: SimdMode,
    scratch: &'a mut ResKernelScratch,
    prof: &mut KernelProfile,
) -> &'a [SlotPrediction] {
    score_doc_inner::<true>(weights, doc, mode, scratch, Some(prof))
}

fn score_doc_inner<'a, const PROFILED: bool>(
    weights: &CiteResWeights,
    doc: &ResidualDoc,
    mode: SimdMode,
    scratch: &'a mut ResKernelScratch,
    mut prof: Option<&mut KernelProfile>,
) -> &'a [SlotPrediction] {
    macro_rules! tick {
        ($field:ident, $body:block) => {{
            if PROFILED {
                if let Some(ref mut p) = prof {
                    let t0 = std::time::Instant::now();
                    let r = $body;
                    p.$field += t0.elapsed().as_secs_f64();
                    r
                } else { $body }
            } else { $body }
        }};
    }

    let n_orig = doc.slots.len();
    scratch.preds.clear();
    if n_orig == 0 { return &scratch.preds; }

    // Partition non-empty slots: all `k == 1` FIRST (`[0..m1_end]`) for exact `W_ov` fusion!
    scratch.order.clear();
    scratch.order.reserve(n_orig);
    scratch.slot_ranges.clear();
    scratch.slot_ranges.reserve(n_orig);
    let mut m = 0usize;
    for (oi, s) in doc.slots.iter().enumerate() {
        if s.cands.len() == 1 {
            scratch.order.push(oi as u32);
            scratch.slot_ranges.push((m, m + 1));
            m += 1;
        }
    }
    scratch.m1_end = m;
    for (oi, s) in doc.slots.iter().enumerate() {
        let k = s.cands.len();
        if k >= 2 {
            scratch.order.push(oi as u32);
            scratch.slot_ranges.push((m, m + k));
            m += k;
        }
    }
    let n = scratch.order.len();
    if n == 0 {
        for s in &doc.slots { scratch.preds.push(SlotPrediction { slot_id: s.slot_id, ..Default::default() }); }
        return &scratch.preds;
    }

    let avx = use_avx2(mode);

    scratch.id_e.resize(n * 10, 0.0);
    scratch.hm.resize(n * D_MODEL, 0.0);
    scratch.hm_tmp.resize(n * D_MODEL, 0.0);
    scratch.xc_sel_pad.resize(m * 16, 0.0);
    scratch.auth_ids.resize(m, 0);
    scratch.h1.resize(m * D_MODEL, 0.0);
    scratch.h_cur.resize(m * D_MODEL, 0.0);
    scratch.g_in.resize(m * 10, 0.0);
    scratch.s1.resize(m, 0.0);
    scratch.sr.resize(m, 0.0);
    scratch.p_rank.resize(m, 0.0);
    scratch.p_g.resize(n, 0.0);
    scratch.z_g.resize(n, 0.0);
    scratch.gate_in.resize(n * 128, 0.0);

    // 1+2+3a. L1D-resident `M_BLK=48` chunked `m_enc_0 -> ln0+silu -> m_enc_1 -> ln1+silu -> c_enc_hm`
    //         (only `id_e` [n, 10] persists; avoids 4 heap round-trips over [n, 48] and `m_in[0..32]`!)
    tick!(m_enc, {
        let mut m_tile = AlignedUninit::<{ M_BLK * 42 }>::uninit();
        let mut tmp_buf = AlignedUninit::<{ M_BLK * D_MODEL }>::uninit();
        let mut base = 0usize;
        while base < n {
            let rem = (n - base).min(M_BLK);
            let m_s = unsafe { m_tile.as_mut_slice(rem * 42) };
            let tmp_s = unsafe { tmp_buf.as_mut_slice(rem * D_MODEL) };
            for r in 0..rem {
                let i = base + r;
                let s = &doc.slots[scratch.order[i] as usize];
                let ke = &weights.kind_emb[(s.kind as usize).min(2)];
                let fe = &weights.form_emb[(s.form_bucket as usize).min(8)];
                let mi = &mut m_s[r * 42..(r + 1) * 42];
                mi[0..RESIDUAL_M_FEATS].copy_from_slice(&s.feats);
                mi[RESIDUAL_M_FEATS..RESIDUAL_M_FEATS + 4].copy_from_slice(ke);
                mi[RESIDUAL_M_FEATS + 4..42].copy_from_slice(fe);
                let ide = &mut scratch.id_e[i * 10..i * 10 + 10];
                ide[0..4].copy_from_slice(ke);
                ide[4..10].copy_from_slice(fe);
            }
            let hm_s = &mut scratch.hm[base * D_MODEL..(base + rem) * D_MODEL];
            let hmt_s = &mut scratch.hm_tmp[base * D_MODEL..(base + rem) * D_MODEL];
            run_linear_out48_bias(avx, m_s, rem, &weights.m_enc_0, tmp_s);
            run_layernorm::<true>(avx, tmp_s, rem, &weights.m_enc_ln0, hm_s);
            run_linear_out48_bias(avx, hm_s, rem, &weights.m_enc_1, tmp_s);
            run_layernorm::<true>(avx, tmp_s, rem, &weights.m_enc_ln1, hm_s);
            run_linear_out48_bias(avx, hm_s, rem, &weights.c_enc_hm, hmt_s);
            base += rem;
        }
    });

    // 3b. Fused zero-skip sparse `W_xc @ xc + hm_tmp` + LN + SiLU straight to `h1`!
    //     Also packs contiguous `xc_sel_pad [M, 16]` once for all 3 pooling steps.
    tick!(c_enc, {
        run_c_enc_sparse(avx, doc, &scratch.order, &scratch.slot_ranges, &scratch.hm_tmp, weights, &mut scratch.h1, &mut scratch.xc_sel_pad, &mut scratch.auth_ids);
    });

    // 4. block1 (k=1 uses W_ov bypass, k>=2 uses L1/L2-resident slot-group chunking + fused FFN + rank_head1)
    run_set_attn_block::<PROFILED>(
        avx, &weights.block1, &mut scratch.h1, m, scratch.m1_end, &scratch.slot_ranges,
        Some((&weights.rank_head1, None, &mut scratch.s1)),
        prof.as_deref_mut().map(|p| (&mut p.b1_gemm, &mut p.b1_attn)),
    );

    let update_p_g = |order: &[u32], z_g: &[f32], p_g: &mut [f32]| {
        for i in 0..n {
            p_g[i] = if doc.slots[order[i] as usize].kind == SlotKind::P1Verify { 1.0 } else { sigmoid(z_g[i]) };
        }
    };

    // 5. initial pool + gate_pre (writes h_win & summ directly into gate_in!)
    tick!(pool_init, {
        pool_rank_and_summary(
            avx, n, &scratch.slot_ranges, &scratch.xc_sel_pad,
            &scratch.s1, &scratch.h1, None, true, &mut scratch.p_rank, &mut scratch.gate_in,
        );
        for i in 0..n {
            let gi = &mut scratch.gate_in[i * 128..(i + 1) * 128];
            gi[0..48].copy_from_slice(&scratch.hm[i * 48..(i + 1) * 48]);
            gi[116..126].copy_from_slice(&scratch.id_e[i * 10..i * 10 + 10]);
            gi[126] = 0.0; gi[127] = 0.0;
        }
        run_f32_head(avx, &scratch.gate_in, n, &weights.gate_pre, &mut scratch.z_g);
        update_p_g(&scratch.order, &scratch.z_g, &mut scratch.p_g);
    });

    tick!(graph_loo, { precompute_graph_indices(doc, m, scratch); });

    // 6. 2-hop document-graph refinement (`rank_head2` fused into `block2` FFN epilogue!)
    let n_auths = (doc.n_auths as usize).max(1);
    for hop in 0..HOPS {
        tick!(graph_loo, { build_graph_cand_feats(avx, n_auths, m, scratch); });
        tick!(g_proj, {
            run_g_proj_fused(avx, &scratch.g_in, &scratch.h1, m, &weights.g_proj_0, &weights.g_proj_ln, &mut scratch.h_cur);
        });
        run_set_attn_block::<PROFILED>(
            avx, &weights.block2, &mut scratch.h_cur, m, scratch.m1_end, &scratch.slot_ranges,
            Some((&weights.rank_head2, Some(&scratch.s1), &mut scratch.sr)),
            prof.as_deref_mut().map(|p| (&mut p.b2_gemm, &mut p.b2_attn)),
        );
        tick!(pool_gate, {
            pool_rank_and_summary(
                avx, n, &scratch.slot_ranges, &scratch.xc_sel_pad,
                &scratch.sr, &scratch.h_cur, Some(&scratch.g_in), hop + 1 < HOPS, &mut scratch.p_rank, &mut scratch.gate_in,
            );
            compute_1d_loo_means(n, hop == 0, scratch);
            run_gate_mlp_fused(avx, &scratch.gate_in, n, &weights.gate_mlp_0, &weights.gate_mlp_ln, &weights.gate_mlp_out, &mut scratch.z_g);
            if hop + 1 < HOPS { update_p_g(&scratch.order, &scratch.z_g, &mut scratch.p_g); }
        });
    }

    // 7. Calibrated per-slot predictions written back in original slot order!
    scratch.preds.resize(n_orig, SlotPrediction::default());
    if n < n_orig {
        for (oi, s) in doc.slots.iter().enumerate() {
            if s.cands.is_empty() { scratch.preds[oi] = SlotPrediction { slot_id: s.slot_id, ..Default::default() }; }
        }
    }
    run_calibrate_preds(avx, doc, weights, &scratch.order, &scratch.slot_ranges, &scratch.sr, &scratch.z_g, &mut scratch.preds);

    &scratch.preds
}

// ---------------------------------------------------------------------------
// Direct Zero-Shim Application onto v2 `Scratch`
// ---------------------------------------------------------------------------

/// Acceptance thresholds for applying residual graph predictions onto `Scratch`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResidualThresholds {
    pub explicit_min_p: f32,
    pub bare_min_p: f32,
    pub verify_switch_min_p: Option<f32>,
}

/// Apply accepted residual predictions directly onto `Scratch` (`resolved`, `resolve_scratch`,
/// and newly promoted unparsed spans) with zero conversion shims.
pub fn apply_predictions_to_scratch(
    rdoc: &ResidualDoc,
    preds: &[SlotPrediction],
    th: ResidualThresholds,
    scratch: &mut Scratch,
) {
    if rdoc.slots.is_empty() || preds.is_empty() { return; }

    let mut out_to_pos: FxMap<u32, usize> = FxMap::default();
    out_to_pos.reserve(scratch.resolved.len());
    let mut used_spans: Vec<(u32, u32)> = Vec::with_capacity(scratch.resolved.len() + 32);
    let mut next_out_id = 0u32;
    for (pos, rc) in scratch.resolved.iter().enumerate() {
        out_to_pos.insert(rc.id.0, pos);
        used_spans.push((rc.full_span.start, rc.full_span.end));
        next_out_id = next_out_id.max(rc.id.0 + 1);
    }

    for (slot, pred) in rdoc.slots.iter().zip(preds.iter()) {
        debug_assert_eq!(slot.slot_id, pred.slot_id);
        let Some(cidx) = pred.best_cand.map(usize::from) else { continue };
        let Some(cand) = slot.cands.get(cidx) else { continue };
        let threshold = match slot.kind {
            SlotKind::ExplicitDisambig => th.explicit_min_p,
            SlotKind::BareGate => th.bare_min_p,
            SlotKind::P1Verify => {
                if cand.is_p1_target { continue; }
                let Some(sw) = th.verify_switch_min_p else { continue };
                sw
            }
        };
        if pred.p_best < threshold { continue; }

        let (ant_out, ant_raw, sp) = match cand.target {
            ResidualTarget::Cite(cid) => (Some(CiteId(cid)), out_to_pos.get(&cid).map(|&p| scratch.resolved[p].raw_index), None),
            ResidualTarget::SourcePart(spi) => (None, None, Some(spi)),
        };
        let reason = match (slot.kind, slot.cite_id.is_some()) {
            (SlotKind::ExplicitDisambig, true) => "residual_explicit",
            (SlotKind::ExplicitDisambig, false) => "residual_explicit_add",
            (SlotKind::BareGate, true) => "residual_bare",
            (SlotKind::BareGate, false) => "residual_bare_add",
            (SlotKind::P1Verify, _) => "residual_switch",
        };

        if let Some(cid) = slot.cite_id {
            let Some(&pos) = out_to_pos.get(&cid) else { continue };
            let ri = scratch.resolved[pos].raw_index as usize;
            scratch.resolved[pos].antecedent = ant_out;
            if let Some(res_slot) = scratch.resolve_scratch.results.get_mut(ri) {
                *res_slot = ResolutionSlot { antecedent: ant_raw, source_part: sp, target_part: sp, reason };
            }
        } else {
            let (sb, eb) = (slot.span.start, slot.span.end);
            if used_spans.iter().any(|&(a, b)| a < eb && sb < b) { continue; }
            used_spans.push((sb, eb));
            let new_ri = scratch.parsed.cites.len() as u32;
            let new_out = next_out_id;
            next_out_id += 1;

            let cite_kind = match slot.form_bucket {
                5 => CiteKind::Ref(RefCite::BareAct),
                6 => CiteKind::Ref(RefCite::BareProvision),
                7 => CiteKind::Ref(RefCite::BareLocator),
                _ if cand.authority == crate::model::Authority::Case => CiteKind::Ref(RefCite::CaseName),
                _ => CiteKind::Ref(RefCite::DefinedInstrument { authority: cand.authority }),
            };
            scratch.parsed.cites.push(ParsedCite {
                span: slot.span, full_span: slot.span, style: None, signal: None, kind: cite_kind,
                year_num: None, pins_start: scratch.parsed.pins.len() as u32, pins_len: 0,
                pin_cite_span: None, parens_start: scratch.parsed.parens.len() as u32, parens_len: 0,
                explicit_short: None, url_span: None, diagnostic_reason: reason,
            });
            scratch.meta.push(CiteMeta { authority: cand.authority, form: Form::Reference, ..CiteMeta::default() });
            scratch.raw_to_out.push(new_out);
            scratch.tmp_pin_ranges.push((scratch.norm_pins.len() as u32, 0));
            scratch.resolve_scratch.results.push(ResolutionSlot { antecedent: ant_raw, source_part: sp, target_part: sp, reason });
            let pos = scratch.resolved.len();
            scratch.resolved.push(ResolvedCite {
                id: CiteId(new_out), span: slot.span, full_span: slot.span, style: None,
                authority: cand.authority, form: Form::Reference, format: None,
                signal: crate::model::SignalKind::None, unit_kind: None, in_quote: false,
                ambiguous: false, alias_backed: false, cluster_id: None, antecedent: ant_out,
                pins_start: scratch.norm_pins.len() as u32, pins_len: 0,
                own_key: Default::default(), raw_index: new_ri,
            });
            out_to_pos.insert(new_out, pos);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    fn avx2_exp_and_silu_match_scalar_within_2e6() {
        if !(std::arch::is_x86_feature_detected!("avx2") && std::arch::is_x86_feature_detected!("fma")) { return; }
        #[cfg(target_arch = "x86")]
        use std::arch::x86::*;
        #[cfg(target_arch = "x86_64")]
        use std::arch::x86_64::*;

        let (mut max_rel_exp2, mut max_rel_exp, mut max_abs_silu) = (0.0f32, 0.0f32, 0.0f32);
        for step in -1200..=1200 {
            let t = step as f32 * 0.1;
            let got_e2 = unsafe {
                let mut oe = [0.0f32; 8];
                _mm256_storeu_ps(oe.as_mut_ptr(), avx2::exp2_ps_avx2(_mm256_set1_ps(t)));
                oe[0]
            };
            let exp2 = t.exp2();
            max_rel_exp2 = max_rel_exp2.max((got_e2 - exp2).abs() / exp2.max(1e-30));
        }
        for step in -800..=800 {
            let x = step as f32 * 0.1;
            let (got_e, got_s) = unsafe {
                let v = _mm256_set1_ps(x);
                let (mut oe, mut os) = ([0.0f32; 8], [0.0f32; 8]);
                _mm256_storeu_ps(oe.as_mut_ptr(), avx2::exp_ps_avx2(v));
                _mm256_storeu_ps(os.as_mut_ptr(), avx2::silu_ps_avx2(_mm256_set1_ps(0.5 * x)));
                (oe[0], os[0])
            };
            if x.abs() <= 20.0 {
                let exp = x.exp();
                max_rel_exp = max_rel_exp.max((got_e - exp).abs() / exp.max(1e-30));
            }
            max_abs_silu = max_abs_silu.max((got_s - silu_half_scalar(0.5 * x)).abs());
        }
        assert!(max_rel_exp2 < 5e-7, "avx2 exp2 max_rel={max_rel_exp2}");
        assert!(max_rel_exp < 2e-6, "avx2 exp max_rel={max_rel_exp}");
        assert!(max_abs_silu < 2e-5, "avx2 silu max_abs={max_abs_silu}");

        let mut max_abs_ln1p = 0.0f32;
        let test_xs: Vec<f32> = (0..=2000).map(|i| (i as f32) * 0.01)
            .chain([0.0f32, 1e-8, 1e-6, 1e-4, 0.0039, 0.004, 0.0041, 0.4142, 0.4143, 1.0, 5.0, 25.0, 100.0, 1000.0])
            .collect();
        for &x in &test_xs {
            let got = unsafe {
                let mut o = [0.0f32; 8];
                _mm256_storeu_ps(o.as_mut_ptr(), avx2::ln1p_ps_avx2(_mm256_set1_ps(x)));
                o[0]
            };
            max_abs_ln1p = max_abs_ln1p.max((got - x.ln_1p()).abs());
        }
        assert!(max_abs_ln1p < 1e-6, "avx2 ln1p max_abs={max_abs_ln1p}");
        for m in [0usize, 1, 2, 3, 4, 5, 7, 11] {
            let mut got: Vec<f32> = (0..m * 10).map(|i| (i as f32) * 0.13).collect();
            let exp: Vec<f32> = got.iter().enumerate().map(|(i, &v)| {
                let lv = v.ln_1p();
                if i % 10 == 8 { lv * 0.25 } else { lv }
            }).collect();
            unsafe { avx2::ln1p_g_in_inplace_avx2(&mut got) };
            for (i, (&g, &e)) in got.iter().zip(exp.iter()).enumerate() {
                assert!((g - e).abs() < 1e-6, "ln1p_g_in m={m} idx={i} got={g} exp={e}");
            }
        }
        let (k_l1p, k_iln) = k_log_lut();
        for k in 1..=16usize {
            let kf = k as f32;
            assert!((k_l1p[k] - kf.ln_1p() / 3.0).abs() == 0.0);
            assert!((k_iln[k] - (kf + 1.0).ln().recip()).abs() == 0.0);
        }
    }

    #[test]
    fn embedded_weights_avx2_scalar_parity_and_end_to_end() {
        let doc = "In R v Oakes, [1986] 1 SCR 103 at para 69, the Supreme Court established the proportionality test. \
            See also R v Jordan, 2016 SCC 27 at para 46. \
            Under the Income Tax Act, RSC 1985, c 1 (5th Supp), s 15, taxpayers must report benefits. \
            Later, the Court applied Oakes at [45] and s. 51 of the Act, while noting Jordan at [50].\n\n\
            1. R v Oakes, [1986] 1 SCR 103.\n\
            2. R v Jordan, 2016 SCC 27.\n\
            3. Oakes, supra note 1, at 138.\n\
            4. Ibid., at 140.\n";
        let opts_off = crate::Options {
            detection_tier: crate::Tier::Safest, resolution_tier: crate::Tier::Safest, ..crate::Options::default()
        };
        assert_eq!(opts_off.residual_mode, None);

        let mut scratch = Scratch::new();
        let (_view, rdoc) = crate::v2::link::extract_with_residuals_into(doc, &opts_off, &mut scratch);
        assert!(!rdoc.slots.is_empty());

        let weights = CiteResWeights::embedded();
        let (mut s_avx, mut s_sca) = (ResKernelScratch::new(), ResKernelScratch::new());
        let p_avx = score_doc(weights, &rdoc, SimdMode::Avx2, &mut s_avx).to_vec();
        let p_sca = score_doc(weights, &rdoc, SimdMode::Scalar, &mut s_sca).to_vec();
        assert_eq!(p_avx.len(), p_sca.len());

        let (mut max_dp, mut max_dz) = (0.0f32, 0.0f32);
        for (a, b) in p_avx.iter().zip(p_sca.iter()) {
            assert_eq!(a.slot_id, b.slot_id);
            assert_eq!(a.best_cand, b.best_cand, "slot {} cand mismatch", a.slot_id);
            max_dp = max_dp.max((a.p_best - b.p_best).abs());
            max_dz = max_dz.max((a.z_gate - b.z_gate).abs());
        }
        assert!(max_dp < 2e-5 && max_dz < 1e-4, "AVX2 vs scalar drift: max_dp={max_dp} max_dz={max_dz}");

        let opts_on = crate::Options { residual_mode: Some(crate::ResidualMode::Balanced), ..opts_off };
        let v_on = crate::v2::link::extract_into(doc, &opts_on, &mut scratch);
        assert!(!v_on.project_citations().is_empty() && !v_on.project_resolutions().is_empty() && !v_on.project_authorities().is_empty());
    }

    #[test]
    fn edge_case_shapes_and_ordering_preserve_exact_parity() {
        use crate::v2::link::residual::{ResidualCandidate, ResidualSlot};
        let weights = CiteResWeights::embedded();
        let make_slot = |slot_id: u32, kind: SlotKind, k: usize, para_id: u32, auth_base: u32| -> ResidualSlot {
            let cands = (0..k).map(|j| {
                let mut feats = [0.0f32; RESIDUAL_C_FEATS];
                feats[(j * 3) % RESIDUAL_C_FEATS] = (j as f32 + 1.0) * 0.25;
                ResidualCandidate {
                    target: ResidualTarget::Cite(j as u32),
                    auth_id: auth_base + (j as u32 % 5),
                    authority: crate::model::Authority::Case,
                    is_core_cl: j == 0,
                    is_p1_target: kind == SlotKind::P1Verify && j == 0,
                    feats,
                }
            }).collect();
            let mut m_feats = [0.0f32; RESIDUAL_M_FEATS];
            m_feats[0] = (slot_id as f32) * 0.05;
            ResidualSlot {
                slot_id,
                kind,
                form_bucket: (slot_id % 9) as u8,
                cite_id: Some(slot_id),
                span: crate::v2::ir::ByteSpan { start: slot_id * 10, end: slot_id * 10 + 5 },
                para_id,
                sent_id: para_id * 2,
                note_id: if slot_id % 2 == 0 { 1 } else { -1 },
                quote_id: if slot_id % 3 == 0 { 2 } else { -1 },
                term_id: slot_id % 4,
                pin_run_id: if slot_id % 3 == 1 { 1 } else { 0 },
                raw_cand_count: k as u16,
                feats: m_feats,
                cands,
            }
        };
        let cases = vec![
            ResidualDoc { n_auths: 0, n_paras: 0, n_sents: 0, n_terms: 0, slots: vec![] },
            ResidualDoc { n_auths: 1, n_paras: 1, n_sents: 1, n_terms: 1, slots: vec![make_slot(10, SlotKind::BareGate, 1, 0, 0)] },
            ResidualDoc { n_auths: 2, n_paras: 1, n_sents: 1, n_terms: 1, slots: vec![make_slot(20, SlotKind::ExplicitDisambig, 2, 0, 0)] },
            ResidualDoc { n_auths: 8, n_paras: 1, n_sents: 1, n_terms: 1, slots: vec![make_slot(30, SlotKind::ExplicitDisambig, 17, 0, 0)] },
            ResidualDoc {
                n_auths: 10, n_paras: 4, n_sents: 8, n_terms: 5,
                slots: vec![
                    make_slot(5, SlotKind::ExplicitDisambig, 17, 0, 0),
                    make_slot(9, SlotKind::BareGate, 0, 1, 0),
                    make_slot(2, SlotKind::P1Verify, 1, 1, 2),
                    make_slot(7, SlotKind::ExplicitDisambig, 5, 2, 1),
                    make_slot(4, SlotKind::BareGate, 12, 2, 0),
                    make_slot(1, SlotKind::ExplicitDisambig, 2, 3, 3),
                ],
            },
        ];
        let (mut s_avx, mut s_sca) = (ResKernelScratch::new(), ResKernelScratch::new());
        for (ci, doc) in cases.iter().enumerate() {
            let p_avx = score_doc(weights, doc, SimdMode::Avx2, &mut s_avx).to_vec();
            let p_sca = score_doc(weights, doc, SimdMode::Scalar, &mut s_sca).to_vec();
            assert_eq!(p_avx.len(), doc.slots.len());
            assert_eq!(p_sca.len(), doc.slots.len());
            for ((s, a), b) in doc.slots.iter().zip(p_avx.iter()).zip(p_sca.iter()) {
                assert_eq!(a.slot_id, s.slot_id, "case {ci} slot order mismatch");
                assert_eq!(b.slot_id, s.slot_id);
                assert_eq!(a.best_cand, b.best_cand, "case {ci} slot {} cand mismatch", s.slot_id);
                assert!((a.p_best - b.p_best).abs() < 2e-5, "case {ci} slot {} dp={}", s.slot_id, (a.p_best - b.p_best).abs());
                assert!((a.z_gate - b.z_gate).abs() < 1e-4, "case {ci} slot {} dz={}", s.slot_id, (a.z_gate - b.z_gate).abs());
            }
        }
    }
}

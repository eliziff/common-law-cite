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
fn fast_ln1p(v: f32) -> f32 {
    if v > 0.0 { v.ln_1p() } else { 0.0 }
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
    w_packed: Vec<f32>, // [out_dim/16][in_dim][16] + optional [in_dim][8]
    bias: Option<Vec<f32>>,
}

impl PackedLinear {
    fn pack(out_dim: usize, in_dim: usize, bias: Option<Vec<f32>>, get: impl Fn(usize, usize) -> f32) -> Self {
        debug_assert!(out_dim % 8 == 0);
        let mut w_packed = Vec::with_capacity(out_dim * in_dim);
        let n16 = out_dim / 16;
        for p in 0..n16 {
            let o0 = p * 16;
            for k in 0..in_dim { for j in 0..16 { w_packed.push(get(o0 + j, k)); } }
        }
        if (out_dim & 8) != 0 {
            let o0 = n16 * 16;
            for k in 0..in_dim { for j in 0..8 { w_packed.push(get(o0 + j, k)); } }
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
        for v in &mut self.w_packed { *v *= 0.5; }
        if let Some(b) = &mut self.bias { for v in b { *v *= 0.5; } }
    }
}

/// `[in_dim, 48]` `k`-major weight table for exact zero-skipping fused projections.
struct KMajor48 {
    in_dim: usize,
    w_km: Vec<f32>, // [k * 48 + o]
    bias: Vec<f32>, // [48]
}

impl KMajor48 {
    fn from_rowwise_i8(
        in_dim: usize,
        in_pad_src: usize,
        w_q: &[i8],
        scales: &[f32],
        bias: Vec<f32>,
    ) -> Self {
        let mut w_km = vec![0.0f32; in_dim * D_MODEL];
        for o in 0..D_MODEL {
            let sc = scales[o];
            let src = &w_q[o * in_pad_src..o * in_pad_src + in_dim];
            for k in 0..in_dim {
                w_km[k * D_MODEL + o] = f32::from(src[k]) * sc;
            }
        }
        Self { in_dim, w_km, bias }
    }
}

struct LayerNorm {
    dim: usize,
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
        let xc = KMajor48::from_rowwise_i8(RESIDUAL_C_FEATS, in_pad, &w_q, &scales, vec![0.0; D_MODEL]);
        let hm = PackedLinear::from_rowwise_i8(D_MODEL, D_MODEL, in_pad, RESIDUAL_C_FEATS, &w_q, &scales, Some(bias));
        Ok((xc, hm))
    }
    fn layernorm(&mut self, dim: usize) -> Result<LayerNorm, &'static str> {
        Ok(LayerNorm { dim, weight: self.f32_vec(dim)?, bias: self.f32_vec(dim)? })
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
        for t in &mut temp_k { *t = r.f32_le()?; }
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
#[derive(Clone, Copy, Debug)]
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
    m_in: Vec<f32>,
    hm: Vec<f32>,
    hm_tmp: Vec<f32>,
    xc_sel_pad: Vec<f32>, // [M, 16] contiguous summary columns (0..13 used, 13..16 zero)
    h1: Vec<f32>,
    h_cur: Vec<f32>,
    g_in: Vec<f32>,
    s1: Vec<f32>,
    sr: Vec<f32>,
    p_rank: Vec<f32>,
    p_joint: Vec<f32>,
    p_g: Vec<f32>,
    z_g: Vec<f32>,
    gate_in: Vec<f32>,
    g_idx: Vec<[u32; 8]>,
    g_n_pairs: [usize; 6],
    para_dense: Vec<u32>,
    term_dense: Vec<u32>,
    n_paras_dense: usize,
    n_terms_dense: usize,
    sent_cnt_vec: Vec<u32>,
    para_cnt_vec: Vec<u32>,
    term_cnt_vec: Vec<u32>,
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
    t_sent: Vec<f32>,
    t_para: Vec<f32>,
    t_note: Vec<f32>,
    t_quote: Vec<f32>,
    t_term: Vec<f32>,
    t_run: Vec<f32>,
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
    let has_tail8 = (out_dim & 8) != 0;
    let bias = w.bias.as_deref();

    for t in 0..rows {
        let xr = &x[t * k_dim..(t + 1) * k_dim];
        let yr = &mut y[t * out_dim..(t + 1) * out_dim];
        for p in 0..n16 {
            let o0 = p * 16;
            let mut acc = [0.0f32; 16];
            if accumulate { acc.copy_from_slice(&yr[o0..o0 + 16]); }
            if let Some(b) = bias { for j in 0..16 { acc[j] += b[o0 + j]; } }
            let panel = &w.w_packed[p * k_dim * 16..(p + 1) * k_dim * 16];
            for k in 0..k_dim {
                let xv = xr[k];
                let wp = &panel[k * 16..(k + 1) * 16];
                for j in 0..16 { acc[j] += xv * wp[j]; }
            }
            if apply_silu { for v in &mut acc { *v = silu_half_scalar(*v); } }
            yr[o0..o0 + 16].copy_from_slice(&acc);
        }
        if has_tail8 {
            let o0 = n16 * 16;
            let mut acc = [0.0f32; 8];
            if accumulate { acc.copy_from_slice(&yr[o0..o0 + 8]); }
            if let Some(b) = bias { for j in 0..8 { acc[j] += b[o0 + j]; } }
            let panel = &w.w_packed[n16 * k_dim * 16..];
            for k in 0..k_dim {
                let xv = xr[k];
                let wp = &panel[k * 8..(k + 1) * 8];
                for j in 0..8 { acc[j] += xv * wp[j]; }
            }
            if apply_silu { for v in &mut acc { *v = silu_half_scalar(*v); } }
            yr[o0..o0 + 8].copy_from_slice(&acc);
        }
    }
}

fn layernorm_scalar(x: &[f32], rows: usize, ln: &LayerNorm, y: &mut [f32], apply_silu: bool, add_res: Option<&[f32]>) {
    let dim = ln.dim;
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
    for o in 0..D_MODEL { acc[o] = base[o] + w.bias[o]; }
    for (k, &xv) in x.iter().enumerate() {
        if xv != 0.0 {
            let wk = &w.w_km[k * D_MODEL..(k + 1) * D_MODEL];
            for o in 0..D_MODEL { acc[o] += xv * wk[o]; }
        }
    }
    let inv_d = 1.0 / (D_MODEL as f32);
    let mean = acc.iter().copied().sum::<f32>() * inv_d;
    let var = acc.iter().map(|&v| { let d = v - mean; d * d }).sum::<f32>() * inv_d;
    let inv_std = (var + LN_EPS).sqrt().recip();
    for o in 0..D_MODEL {
        out[o] = silu_half_scalar((acc[o] - mean) * inv_std * ln.weight[o] + ln.bias[o]);
    }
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
    pub(super) unsafe fn exp2_ps_avx2(t: __m256) -> __m256 {
        let tc = _mm256_min_ps(_mm256_max_ps(t, _mm256_set1_ps(-126.0)), _mm256_set1_ps(127.0));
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

    #[cfg(test)]
    #[inline]
    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn exp_ps_avx2(x: __m256) -> __m256 {
        exp2_ps_avx2(_mm256_mul_ps(x, _mm256_set1_ps(LOG2E)))
    }

    /// Full-precision vectorized `ln(1 + x)` for `x >= 0.0` (exact `0.0` at `x == 0.0`).
    /// Range-reduces `1 + x = m * 2^e` with `m in [sqrt(0.5), sqrt(2)]` (`|f| <= 0.1716`),
    /// uses `ln(m) = 2*f*(1 + f^2/3 + f^4/5 + f^6/7)`, and blends `x*(1 - 0.5*x)` for `x < 0.004`.
    #[inline]
    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn ln1p_ps_avx2(x: __m256) -> __m256 {
        let zero = _mm256_setzero_ps();
        let xp = _mm256_max_ps(x, zero);
        let one = _mm256_set1_ps(1.0_f32);
        let y = _mm256_add_ps(xp, one);
        let yi = _mm256_add_epi32(_mm256_castps_si256(y), _mm256_set1_epi32(0x004a_fb0d));
        let e = _mm256_sub_epi32(_mm256_srli_epi32(yi, 23), _mm256_set1_epi32(127));
        let m = _mm256_castsi256_ps(_mm256_add_epi32(
            _mm256_and_si256(yi, _mm256_set1_epi32(0x007f_ffff)),
            _mm256_set1_epi32(0x3f35_04f3),
        ));
        let f = _mm256_mul_ps(_mm256_sub_ps(m, one), rcp_nr_avx2(_mm256_add_ps(m, one)));
        let f2 = _mm256_mul_ps(f, f);
        let poly = _mm256_fmadd_ps(
            _mm256_fmadd_ps(
                _mm256_fmadd_ps(_mm256_set1_ps(1.0 / 7.0), f2, _mm256_set1_ps(1.0 / 5.0)),
                f2,
                _mm256_set1_ps(1.0 / 3.0),
            ),
            f2,
            one,
        );
        let ln_m = _mm256_mul_ps(_mm256_add_ps(f, f), poly);
        let log_big = _mm256_fmadd_ps(_mm256_cvtepi32_ps(e), _mm256_set1_ps(core::f32::consts::LN_2), ln_m);
        let log_small = _mm256_mul_ps(xp, _mm256_fnmadd_ps(_mm256_set1_ps(0.5_f32), xp, one));
        let small = _mm256_cmp_ps(xp, _mm256_set1_ps(0.004_f32), _CMP_LT_OQ);
        _mm256_blendv_ps(log_big, log_small, small)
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
            _mm256_storeu_ps(p.add(i + 8), ln1p_ps_avx2(_mm256_loadu_ps(p.add(i + 8))));
            _mm256_storeu_ps(p.add(i + 16), ln1p_ps_avx2(_mm256_loadu_ps(p.add(i + 16))));
            _mm256_storeu_ps(p.add(i + 24), ln1p_ps_avx2(_mm256_loadu_ps(p.add(i + 24))));
            _mm256_storeu_ps(p.add(i + 32), ln1p_ps_avx2(_mm256_loadu_ps(p.add(i + 32))));
            *p.add(i + 8) *= 0.25;
            *p.add(i + 18) *= 0.25;
            *p.add(i + 28) *= 0.25;
            *p.add(i + 38) *= 0.25;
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

    /// Pure-FP32 Estrin rational `[4/4]` `tanh` SiLU taking pre-halved input `u = 0.5 * v`
    /// (`0.5` is folded at weight-load time into all SiLU producers: `ff1` and SiLU-feeding LNs).
    /// Evaluates `p01/p23/q01/q23` in parallel (4x ILP, `< 2e-6` vs scalar across `[-80, 80]`).
    #[inline]
    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn silu_ps_avx2(u_raw: __m256) -> __m256 {
        let u = _mm256_max_ps(u_raw, _mm256_set1_ps(-9.0_f32));
        let uc = _mm256_min_ps(u, _mm256_set1_ps(9.0_f32));
        let u2 = _mm256_mul_ps(uc, uc);
        let u4 = _mm256_mul_ps(u2, u2);
        let p01 = _mm256_fmadd_ps(_mm256_set1_ps(0.13326962_f32), u2, _mm256_set1_ps(0.9999999_f32));
        let p23 = _mm256_fmadd_ps(_mm256_set1_ps(1.9654418e-5_f32), u2, _mm256_set1_ps(0.0034331632_f32));
        let q01 = _mm256_fmadd_ps(_mm256_set1_ps(0.4666021_f32), u2, _mm256_set1_ps(1.0_f32));
        let q23 = _mm256_fmadd_ps(_mm256_set1_ps(0.00031866747_f32), u2, _mm256_set1_ps(0.025634845_f32));
        let p = _mm256_fmadd_ps(_mm256_fmadd_ps(_mm256_set1_ps(1.2167953e-8_f32), u4, p23), u4, p01);
        let q = _mm256_fmadd_ps(_mm256_fmadd_ps(_mm256_set1_ps(7.26212e-7_f32), u4, q23), u4, q01);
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

    /// Normalize 6 YMM lanes (dim 48), apply affine `w/b`, optional `SiLU`, optional residual add, and store.
    macro_rules! ln48_store {
        ($c0:expr, $c1:expr, $c2:expr, $c3:expr, $c4:expr, $c5:expr,
         $w0:expr, $w1:expr, $w2:expr, $w3:expr, $w4:expr, $w5:expr,
         $b0:expr, $b1:expr, $b2:expr, $b3:expr, $b4:expr, $b5:expr,
         $silu:expr, $res:expr, $out:expr) => {{
            const INV48: f32 = 1.0 / 48.0;
            let s = _mm256_add_ps(_mm256_add_ps(_mm256_add_ps($c0, $c1), _mm256_add_ps($c2, $c3)), _mm256_add_ps($c4, $c5));
            let vm = _mm256_set1_ps(hsum_ps_avx2(s) * INV48);
            let (d0, d1, d2, d3, d4, d5) = (
                _mm256_sub_ps($c0, vm), _mm256_sub_ps($c1, vm), _mm256_sub_ps($c2, vm),
                _mm256_sub_ps($c3, vm), _mm256_sub_ps($c4, vm), _mm256_sub_ps($c5, vm),
            );
            let mut vv = _mm256_mul_ps(d0, d0);
            vv = _mm256_fmadd_ps(d1, d1, vv); vv = _mm256_fmadd_ps(d2, d2, vv);
            vv = _mm256_fmadd_ps(d3, d3, vv); vv = _mm256_fmadd_ps(d4, d4, vv); vv = _mm256_fmadd_ps(d5, d5, vv);
            let vi = rsqrt_nr_bcast_avx2(hsum_ps_avx2(vv) * INV48 + LN_EPS);
            let mut o0 = _mm256_fmadd_ps(_mm256_mul_ps(d0, vi), $w0, $b0);
            let mut o1 = _mm256_fmadd_ps(_mm256_mul_ps(d1, vi), $w1, $b1);
            let mut o2 = _mm256_fmadd_ps(_mm256_mul_ps(d2, vi), $w2, $b2);
            let mut o3 = _mm256_fmadd_ps(_mm256_mul_ps(d3, vi), $w3, $b3);
            let mut o4 = _mm256_fmadd_ps(_mm256_mul_ps(d4, vi), $w4, $b4);
            let mut o5 = _mm256_fmadd_ps(_mm256_mul_ps(d5, vi), $w5, $b5);
            if $silu {
                o0 = silu_ps_avx2(o0); o1 = silu_ps_avx2(o1); o2 = silu_ps_avx2(o2);
                o3 = silu_ps_avx2(o3); o4 = silu_ps_avx2(o4); o5 = silu_ps_avx2(o5);
            }
            if let Some(rr) = $res {
                let rr: *const f32 = rr;
                o0 = _mm256_add_ps(o0, _mm256_loadu_ps(rr)); o1 = _mm256_add_ps(o1, _mm256_loadu_ps(rr.add(8)));
                o2 = _mm256_add_ps(o2, _mm256_loadu_ps(rr.add(16))); o3 = _mm256_add_ps(o3, _mm256_loadu_ps(rr.add(24)));
                o4 = _mm256_add_ps(o4, _mm256_loadu_ps(rr.add(32))); o5 = _mm256_add_ps(o5, _mm256_loadu_ps(rr.add(40)));
            }
            let out_p: *mut f32 = $out;
            _mm256_storeu_ps(out_p, o0); _mm256_storeu_ps(out_p.add(8), o1); _mm256_storeu_ps(out_p.add(16), o2);
            _mm256_storeu_ps(out_p.add(24), o3); _mm256_storeu_ps(out_p.add(32), o4); _mm256_storeu_ps(out_p.add(40), o5);
        }};
    }

    /// 6-row (or 2/1-row tail) x 16-col (or 8-col tail) packed micro-kernel step.
    macro_rules! gemm_tile16 {
        ($x_ptr:expr, $y_ptr:expr, $k_dim:expr, $out_dim:expr, $o:expr, $panel_base:expr,
         $b0:expr, $b1:expr, $has_b:expr, $acc:expr, [$($r:tt),+]) => {{
            let mut wp = $panel_base;
            let _ = &mut wp;
            gemm_tile16!(@rows $x_ptr, $y_ptr, $k_dim, $out_dim, $o, wp, $b0, $b1, $has_b, $acc, [$($r),+])
        }};
        (@rows $x:expr, $y:expr, $kd:expr, $od:expr, $o:expr, $wp:expr, $b0:expr, $b1:expr, $hb:expr, $acc:expr, [0,1,2,3,4,5]) => {{
            let (x0, x1, x2, x3, x4, x5) = ($x, $x.add($kd), $x.add(2*$kd), $x.add(3*$kd), $x.add(4*$kd), $x.add(5*$kd));
            let (y0, y1, y2, y3, y4, y5) = ($y, $y.add($od), $y.add(2*$od), $y.add(3*$od), $y.add(4*$od), $y.add(5*$od));
            let (mut c00, mut c01, mut c10, mut c11, mut c20, mut c21, mut c30, mut c31, mut c40, mut c41, mut c50, mut c51) =
                if $acc {
                    let mut t = (
                        _mm256_loadu_ps(y0.add($o)), _mm256_loadu_ps(y0.add($o+8)),
                        _mm256_loadu_ps(y1.add($o)), _mm256_loadu_ps(y1.add($o+8)),
                        _mm256_loadu_ps(y2.add($o)), _mm256_loadu_ps(y2.add($o+8)),
                        _mm256_loadu_ps(y3.add($o)), _mm256_loadu_ps(y3.add($o+8)),
                        _mm256_loadu_ps(y4.add($o)), _mm256_loadu_ps(y4.add($o+8)),
                        _mm256_loadu_ps(y5.add($o)), _mm256_loadu_ps(y5.add($o+8)),
                    );
                    if $hb {
                        t.0 = _mm256_add_ps(t.0, $b0); t.1 = _mm256_add_ps(t.1, $b1);
                        t.2 = _mm256_add_ps(t.2, $b0); t.3 = _mm256_add_ps(t.3, $b1);
                        t.4 = _mm256_add_ps(t.4, $b0); t.5 = _mm256_add_ps(t.5, $b1);
                        t.6 = _mm256_add_ps(t.6, $b0); t.7 = _mm256_add_ps(t.7, $b1);
                        t.8 = _mm256_add_ps(t.8, $b0); t.9 = _mm256_add_ps(t.9, $b1);
                        t.10 = _mm256_add_ps(t.10, $b0); t.11 = _mm256_add_ps(t.11, $b1);
                    }
                    t
                } else { ($b0, $b1, $b0, $b1, $b0, $b1, $b0, $b1, $b0, $b1, $b0, $b1) };
            for k in 0..$kd {
                let (w0, w1) = (_mm256_loadu_ps($wp), _mm256_loadu_ps($wp.add(8)));
                $wp = $wp.add(16);
                let v0 = _mm256_broadcast_ss(&*x0.add(k)); c00 = _mm256_fmadd_ps(v0, w0, c00); c01 = _mm256_fmadd_ps(v0, w1, c01);
                let v1 = _mm256_broadcast_ss(&*x1.add(k)); c10 = _mm256_fmadd_ps(v1, w0, c10); c11 = _mm256_fmadd_ps(v1, w1, c11);
                let v2 = _mm256_broadcast_ss(&*x2.add(k)); c20 = _mm256_fmadd_ps(v2, w0, c20); c21 = _mm256_fmadd_ps(v2, w1, c21);
                let v3 = _mm256_broadcast_ss(&*x3.add(k)); c30 = _mm256_fmadd_ps(v3, w0, c30); c31 = _mm256_fmadd_ps(v3, w1, c31);
                let v4 = _mm256_broadcast_ss(&*x4.add(k)); c40 = _mm256_fmadd_ps(v4, w0, c40); c41 = _mm256_fmadd_ps(v4, w1, c41);
                let v5 = _mm256_broadcast_ss(&*x5.add(k)); c50 = _mm256_fmadd_ps(v5, w0, c50); c51 = _mm256_fmadd_ps(v5, w1, c51);
            }
            _mm256_storeu_ps(y0.add($o), c00); _mm256_storeu_ps(y0.add($o+8), c01);
            _mm256_storeu_ps(y1.add($o), c10); _mm256_storeu_ps(y1.add($o+8), c11);
            _mm256_storeu_ps(y2.add($o), c20); _mm256_storeu_ps(y2.add($o+8), c21);
            _mm256_storeu_ps(y3.add($o), c30); _mm256_storeu_ps(y3.add($o+8), c31);
            _mm256_storeu_ps(y4.add($o), c40); _mm256_storeu_ps(y4.add($o+8), c41);
            _mm256_storeu_ps(y5.add($o), c50); _mm256_storeu_ps(y5.add($o+8), c51);
        }};
        (@rows $x:expr, $y:expr, $kd:expr, $od:expr, $o:expr, $wp:expr, $b0:expr, $b1:expr, $hb:expr, $acc:expr, [0,1,2,3]) => {{
            let (x0, x1, x2, x3) = ($x, $x.add($kd), $x.add(2*$kd), $x.add(3*$kd));
            let (y0, y1, y2, y3) = ($y, $y.add($od), $y.add(2*$od), $y.add(3*$od));
            let (mut c00, mut c01, mut c10, mut c11, mut c20, mut c21, mut c30, mut c31) = if $acc {
                let mut t = (
                    _mm256_loadu_ps(y0.add($o)), _mm256_loadu_ps(y0.add($o+8)),
                    _mm256_loadu_ps(y1.add($o)), _mm256_loadu_ps(y1.add($o+8)),
                    _mm256_loadu_ps(y2.add($o)), _mm256_loadu_ps(y2.add($o+8)),
                    _mm256_loadu_ps(y3.add($o)), _mm256_loadu_ps(y3.add($o+8)),
                );
                if $hb {
                    t.0 = _mm256_add_ps(t.0, $b0); t.1 = _mm256_add_ps(t.1, $b1); t.2 = _mm256_add_ps(t.2, $b0); t.3 = _mm256_add_ps(t.3, $b1);
                    t.4 = _mm256_add_ps(t.4, $b0); t.5 = _mm256_add_ps(t.5, $b1); t.6 = _mm256_add_ps(t.6, $b0); t.7 = _mm256_add_ps(t.7, $b1);
                }
                t
            } else { ($b0, $b1, $b0, $b1, $b0, $b1, $b0, $b1) };
            for k in 0..$kd {
                let (w0, w1) = (_mm256_loadu_ps($wp), _mm256_loadu_ps($wp.add(8)));
                $wp = $wp.add(16);
                let v0 = _mm256_broadcast_ss(&*x0.add(k)); c00 = _mm256_fmadd_ps(v0, w0, c00); c01 = _mm256_fmadd_ps(v0, w1, c01);
                let v1 = _mm256_broadcast_ss(&*x1.add(k)); c10 = _mm256_fmadd_ps(v1, w0, c10); c11 = _mm256_fmadd_ps(v1, w1, c11);
                let v2 = _mm256_broadcast_ss(&*x2.add(k)); c20 = _mm256_fmadd_ps(v2, w0, c20); c21 = _mm256_fmadd_ps(v2, w1, c21);
                let v3 = _mm256_broadcast_ss(&*x3.add(k)); c30 = _mm256_fmadd_ps(v3, w0, c30); c31 = _mm256_fmadd_ps(v3, w1, c31);
            }
            _mm256_storeu_ps(y0.add($o), c00); _mm256_storeu_ps(y0.add($o+8), c01);
            _mm256_storeu_ps(y1.add($o), c10); _mm256_storeu_ps(y1.add($o+8), c11);
            _mm256_storeu_ps(y2.add($o), c20); _mm256_storeu_ps(y2.add($o+8), c21);
            _mm256_storeu_ps(y3.add($o), c30); _mm256_storeu_ps(y3.add($o+8), c31);
        }};
        (@rows $x:expr, $y:expr, $kd:expr, $od:expr, $o:expr, $wp:expr, $b0:expr, $b1:expr, $hb:expr, $acc:expr, [0,1,2]) => {{
            let (x0, x1, x2) = ($x, $x.add($kd), $x.add(2*$kd));
            let (y0, y1, y2) = ($y, $y.add($od), $y.add(2*$od));
            let (mut c00, mut c01, mut c10, mut c11, mut c20, mut c21) = if $acc {
                let mut t = (
                    _mm256_loadu_ps(y0.add($o)), _mm256_loadu_ps(y0.add($o+8)),
                    _mm256_loadu_ps(y1.add($o)), _mm256_loadu_ps(y1.add($o+8)),
                    _mm256_loadu_ps(y2.add($o)), _mm256_loadu_ps(y2.add($o+8)),
                );
                if $hb {
                    t.0 = _mm256_add_ps(t.0, $b0); t.1 = _mm256_add_ps(t.1, $b1);
                    t.2 = _mm256_add_ps(t.2, $b0); t.3 = _mm256_add_ps(t.3, $b1);
                    t.4 = _mm256_add_ps(t.4, $b0); t.5 = _mm256_add_ps(t.5, $b1);
                }
                t
            } else { ($b0, $b1, $b0, $b1, $b0, $b1) };
            for k in 0..$kd {
                let (w0, w1) = (_mm256_loadu_ps($wp), _mm256_loadu_ps($wp.add(8)));
                $wp = $wp.add(16);
                let v0 = _mm256_broadcast_ss(&*x0.add(k)); c00 = _mm256_fmadd_ps(v0, w0, c00); c01 = _mm256_fmadd_ps(v0, w1, c01);
                let v1 = _mm256_broadcast_ss(&*x1.add(k)); c10 = _mm256_fmadd_ps(v1, w0, c10); c11 = _mm256_fmadd_ps(v1, w1, c11);
                let v2 = _mm256_broadcast_ss(&*x2.add(k)); c20 = _mm256_fmadd_ps(v2, w0, c20); c21 = _mm256_fmadd_ps(v2, w1, c21);
            }
            _mm256_storeu_ps(y0.add($o), c00); _mm256_storeu_ps(y0.add($o+8), c01);
            _mm256_storeu_ps(y1.add($o), c10); _mm256_storeu_ps(y1.add($o+8), c11);
            _mm256_storeu_ps(y2.add($o), c20); _mm256_storeu_ps(y2.add($o+8), c21);
        }};
        (@rows $x:expr, $y:expr, $kd:expr, $od:expr, $o:expr, $wp:expr, $b0:expr, $b1:expr, $hb:expr, $acc:expr, [0,1]) => {{
            let (x0, x1) = ($x, $x.add($kd));
            let (y0, y1) = ($y, $y.add($od));
            let (mut c00, mut c01, mut c10, mut c11) = if $acc {
                let mut t = (
                    _mm256_loadu_ps(y0.add($o)), _mm256_loadu_ps(y0.add($o+8)),
                    _mm256_loadu_ps(y1.add($o)), _mm256_loadu_ps(y1.add($o+8)),
                );
                if $hb { t.0 = _mm256_add_ps(t.0, $b0); t.1 = _mm256_add_ps(t.1, $b1); t.2 = _mm256_add_ps(t.2, $b0); t.3 = _mm256_add_ps(t.3, $b1); }
                t
            } else { ($b0, $b1, $b0, $b1) };
            for k in 0..$kd {
                let (w0, w1) = (_mm256_loadu_ps($wp), _mm256_loadu_ps($wp.add(8)));
                $wp = $wp.add(16);
                let v0 = _mm256_broadcast_ss(&*x0.add(k)); c00 = _mm256_fmadd_ps(v0, w0, c00); c01 = _mm256_fmadd_ps(v0, w1, c01);
                let v1 = _mm256_broadcast_ss(&*x1.add(k)); c10 = _mm256_fmadd_ps(v1, w0, c10); c11 = _mm256_fmadd_ps(v1, w1, c11);
            }
            _mm256_storeu_ps(y0.add($o), c00); _mm256_storeu_ps(y0.add($o+8), c01);
            _mm256_storeu_ps(y1.add($o), c10); _mm256_storeu_ps(y1.add($o+8), c11);
        }};
        (@rows $x:expr, $y:expr, $kd:expr, $od:expr, $o:expr, $wp:expr, $b0:expr, $b1:expr, $hb:expr, $acc:expr, [0]) => {{
            let (mut c00, mut c01) = if $acc {
                let (mut a0, mut a1) = (_mm256_loadu_ps($y.add($o)), _mm256_loadu_ps($y.add($o+8)));
                if $hb { a0 = _mm256_add_ps(a0, $b0); a1 = _mm256_add_ps(a1, $b1); }
                (a0, a1)
            } else { ($b0, $b1) };
            for k in 0..$kd {
                let (w0, w1) = (_mm256_loadu_ps($wp), _mm256_loadu_ps($wp.add(8)));
                $wp = $wp.add(16);
                let v0 = _mm256_broadcast_ss(&*$x.add(k)); c00 = _mm256_fmadd_ps(v0, w0, c00); c01 = _mm256_fmadd_ps(v0, w1, c01);
            }
            _mm256_storeu_ps($y.add($o), c00); _mm256_storeu_ps($y.add($o+8), c01);
        }};
    }

    macro_rules! gemm_tail8 {
        ($x:expr, $y:expr, $kd:expr, $od:expr, $o:expr, $panel:expr, $b0:expr, $hb:expr, $acc:expr, 6) => {{
            let (x0, x1, x2, x3, x4, x5) = ($x, $x.add($kd), $x.add(2*$kd), $x.add(3*$kd), $x.add(4*$kd), $x.add(5*$kd));
            let (y0, y1, y2, y3, y4, y5) = ($y, $y.add($od), $y.add(2*$od), $y.add(3*$od), $y.add(4*$od), $y.add(5*$od));
            let (mut c0, mut c1, mut c2, mut c3, mut c4, mut c5) = if $acc {
                let mut t = (
                    _mm256_loadu_ps(y0.add($o)), _mm256_loadu_ps(y1.add($o)), _mm256_loadu_ps(y2.add($o)),
                    _mm256_loadu_ps(y3.add($o)), _mm256_loadu_ps(y4.add($o)), _mm256_loadu_ps(y5.add($o)),
                );
                if $hb {
                    t.0 = _mm256_add_ps(t.0, $b0); t.1 = _mm256_add_ps(t.1, $b0); t.2 = _mm256_add_ps(t.2, $b0);
                    t.3 = _mm256_add_ps(t.3, $b0); t.4 = _mm256_add_ps(t.4, $b0); t.5 = _mm256_add_ps(t.5, $b0);
                }
                t
            } else { ($b0, $b0, $b0, $b0, $b0, $b0) };
            let mut wp = $panel;
            for k in 0..$kd {
                let vw = _mm256_loadu_ps(wp); wp = wp.add(8);
                c0 = _mm256_fmadd_ps(_mm256_broadcast_ss(&*x0.add(k)), vw, c0);
                c1 = _mm256_fmadd_ps(_mm256_broadcast_ss(&*x1.add(k)), vw, c1);
                c2 = _mm256_fmadd_ps(_mm256_broadcast_ss(&*x2.add(k)), vw, c2);
                c3 = _mm256_fmadd_ps(_mm256_broadcast_ss(&*x3.add(k)), vw, c3);
                c4 = _mm256_fmadd_ps(_mm256_broadcast_ss(&*x4.add(k)), vw, c4);
                c5 = _mm256_fmadd_ps(_mm256_broadcast_ss(&*x5.add(k)), vw, c5);
            }
            _mm256_storeu_ps(y0.add($o), c0); _mm256_storeu_ps(y1.add($o), c1); _mm256_storeu_ps(y2.add($o), c2);
            _mm256_storeu_ps(y3.add($o), c3); _mm256_storeu_ps(y4.add($o), c4); _mm256_storeu_ps(y5.add($o), c5);
        }};
        ($x:expr, $y:expr, $kd:expr, $od:expr, $o:expr, $panel:expr, $b0:expr, $hb:expr, $acc:expr, 1) => {{
            let mut c0 = if $acc {
                let a = _mm256_loadu_ps($y.add($o));
                if $hb { _mm256_add_ps(a, $b0) } else { a }
            } else { $b0 };
            let mut wp = $panel;
            for k in 0..$kd {
                let vw = _mm256_loadu_ps(wp); wp = wp.add(8);
                c0 = _mm256_fmadd_ps(_mm256_broadcast_ss(&*$x.add(k)), vw, c0);
            }
            _mm256_storeu_ps($y.add($o), c0);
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
            while r + 2 <= $rem {
                gemm_tile16!($x_ptr.add(r * $kd), $y_ptr.add(r * $od), $kd, $od, $o, $panel, $b0, $b1, $hb, $acc, [0,1]);
                r += 2;
            }
            if r < $rem {
                gemm_tile16!($x_ptr.add(r * $kd), $y_ptr.add(r * $od), $kd, $od, $o, $panel, $b0, $b1, $hb, $acc, [0]);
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
        let (x_ptr, y_ptr, w_base) = (x.as_ptr(), y.as_mut_ptr(), w.w_packed.as_ptr());
        let full6 = (rows / 6) * 6;
        for p in 0..(OUT_DIM / 16) {
            let o = p * 16;
            let panel = w_base.add(p * D_MODEL * 16);
            let mut r = 0usize;
            while r < full6 {
                gemm_tile16!(x_ptr.add(r * D_MODEL), y_ptr.add(r * OUT_DIM), D_MODEL, OUT_DIM, o, panel, zero, zero, false, ACC, [0,1,2,3,4,5]);
                r += 6;
            }
            match rows - r {
                0 => {}
                1 => gemm_tile16!(x_ptr.add(r * D_MODEL), y_ptr.add(r * OUT_DIM), D_MODEL, OUT_DIM, o, panel, zero, zero, false, ACC, [0]),
                2 => gemm_tile16!(x_ptr.add(r * D_MODEL), y_ptr.add(r * OUT_DIM), D_MODEL, OUT_DIM, o, panel, zero, zero, false, ACC, [0,1]),
                3 => gemm_tile16!(x_ptr.add(r * D_MODEL), y_ptr.add(r * OUT_DIM), D_MODEL, OUT_DIM, o, panel, zero, zero, false, ACC, [0,1,2]),
                4 => gemm_tile16!(x_ptr.add(r * D_MODEL), y_ptr.add(r * OUT_DIM), D_MODEL, OUT_DIM, o, panel, zero, zero, false, ACC, [0,1,2,3]),
                _ => {
                    gemm_tile16!(x_ptr.add(r * D_MODEL), y_ptr.add(r * OUT_DIM), D_MODEL, OUT_DIM, o, panel, zero, zero, false, ACC, [0,1,2]);
                    gemm_tile16!(x_ptr.add((r + 3) * D_MODEL), y_ptr.add((r + 3) * OUT_DIM), D_MODEL, OUT_DIM, o, panel, zero, zero, false, ACC, [0,1]);
                }
            }
        }
    }

    #[inline]
    #[target_feature(enable = "avx2,fma")]
    unsafe fn silu_inplace_8x_avx2(ptr: *mut f32, n: usize) {
        debug_assert!(n % 8 == 0);
        let mut i = 0usize;
        while i + 16 <= n {
            let a = _mm256_loadu_ps(ptr.add(i));
            let b = _mm256_loadu_ps(ptr.add(i + 8));
            _mm256_storeu_ps(ptr.add(i), silu_ps_avx2(a));
            _mm256_storeu_ps(ptr.add(i + 8), silu_ps_avx2(b));
            i += 16;
        }
        if i < n {
            _mm256_storeu_ps(ptr.add(i), silu_ps_avx2(_mm256_loadu_ps(ptr.add(i))));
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
            let (lw0, lw1, lw2, lw3, lw4, lw5) = (_mm256_loadu_ps(wp), _mm256_loadu_ps(wp.add(8)), _mm256_loadu_ps(wp.add(16)), _mm256_loadu_ps(wp.add(24)), _mm256_loadu_ps(wp.add(32)), _mm256_loadu_ps(wp.add(40)));
            let (lb0, lb1, lb2, lb3, lb4, lb5) = (_mm256_loadu_ps(lbp), _mm256_loadu_ps(lbp.add(8)), _mm256_loadu_ps(lbp.add(16)), _mm256_loadu_ps(lbp.add(24)), _mm256_loadu_ps(lbp.add(32)), _mm256_loadu_ps(lbp.add(40)));
            for r in 0..rem {
                let yr = y_ptr.add(r * D_MODEL);
                let hr = hp_all.add((base_t + r) * D_MODEL);
                let or = op_all.add((base_t + r) * D_MODEL);
                ln48_store!(
                    _mm256_loadu_ps(yr), _mm256_loadu_ps(yr.add(8)), _mm256_loadu_ps(yr.add(16)),
                    _mm256_loadu_ps(yr.add(24)), _mm256_loadu_ps(yr.add(32)), _mm256_loadu_ps(yr.add(40)),
                    lw0, lw1, lw2, lw3, lw4, lw5, lb0, lb1, lb2, lb3, lb4, lb5, true, Some(hr), or
                );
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
        const HALF_MID: usize = D_MODEL;
        let mut x_buf = AlignedUninit::<{ FFN_CHUNK * D_MODEL }>::uninit();
        let mut m_buf = AlignedUninit::<{ FFN_CHUNK * HALF_MID }>::uninit();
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
            {
                let (lw0, lw1, lw2, lw3, lw4, lw5) = (_mm256_loadu_ps(wp), _mm256_loadu_ps(wp.add(8)), _mm256_loadu_ps(wp.add(16)), _mm256_loadu_ps(wp.add(24)), _mm256_loadu_ps(wp.add(32)), _mm256_loadu_ps(wp.add(40)));
                let (lb0, lb1, lb2, lb3, lb4, lb5) = (_mm256_loadu_ps(lbp), _mm256_loadu_ps(lbp.add(8)), _mm256_loadu_ps(lbp.add(16)), _mm256_loadu_ps(lbp.add(24)), _mm256_loadu_ps(lbp.add(32)), _mm256_loadu_ps(lbp.add(40)));
                for r in 0..rem {
                    let hr = h_ptr.add(r * D_MODEL);
                    ln48_store!(
                        _mm256_loadu_ps(hr), _mm256_loadu_ps(hr.add(8)), _mm256_loadu_ps(hr.add(16)),
                        _mm256_loadu_ps(hr.add(24)), _mm256_loadu_ps(hr.add(32)), _mm256_loadu_ps(hr.add(40)),
                        lw0, lw1, lw2, lw3, lw4, lw5, lb0, lb1, lb2, lb3, lb4, lb5, false, None::<*const f32>, x_ptr.add(r * D_MODEL)
                    );
                }
            }
            let full6 = (rem / 6) * 6;
            // Two `HALF_MID=48` passes keep `x + m48 + ff_half = 22.5 KiB` inside both P-core (48K) and E-core (32K) L1D!
            let zero = _mm256_setzero_ps();
            for half in 0..2usize {
                gemm_chunk_panels!(x_ptr, m_ptr, rem, full6, D_MODEL, HALF_MID, 3, ff1_w.add(half * 3 * D_MODEL * 16), ff1_b.add(half * HALF_MID), true, false);
                silu_inplace_8x_avx2(m_ptr, rem * HALF_MID);
                for p in 0..3usize {
                    let o = p * 16;
                    let panel = ff2_w.add(p * MID * 16 + half * HALF_MID * 16);
                    if half == 0 {
                        let (b0, b1) = (_mm256_loadu_ps(ff2_b.add(o)), _mm256_loadu_ps(ff2_b.add(o + 8)));
                        gemm_chunk_panels!(@run m_ptr, h_ptr, rem, full6, HALF_MID, D_MODEL, o, panel, b0, b1, true, true);
                    } else {
                        gemm_chunk_panels!(@run m_ptr, h_ptr, rem, full6, HALF_MID, D_MODEL, o, panel, zero, zero, false, true);
                    }
                }
            }
            if let Some((head, s1_opt, ref mut dst_all)) = rank_head {
                let dst = &mut dst_all[base_t..base_t + rem];
                let accumulate = if let Some(s1) = s1_opt { dst.copy_from_slice(&s1[base_t..base_t + rem]); true } else { false };
                f32_head_avx2(core::slice::from_raw_parts(h_ptr, rem * D_MODEL), rem, head, dst, accumulate);
            }
            base_t += rem;
        }
    }

    /// Single-pass fused sparse `KMajor48` projection + `LayerNorm(48)` + `SiLU` across ALL candidates,
    /// hoisting `ln_w`/`ln_b` ONCE per doc (instead of per candidate) and packing `xc_sel_pad [M, 16]`.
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
    ) {
        let (wp, bp, wb) = (ln.weight.as_ptr(), ln.bias.as_ptr(), w.bias.as_ptr());
        let (lw0, lw1, lw2, lw3, lw4, lw5) = (_mm256_loadu_ps(wp), _mm256_loadu_ps(wp.add(8)), _mm256_loadu_ps(wp.add(16)), _mm256_loadu_ps(wp.add(24)), _mm256_loadu_ps(wp.add(32)), _mm256_loadu_ps(wp.add(40)));
        let (lb0, lb1, lb2, lb3, lb4, lb5) = (_mm256_loadu_ps(bp), _mm256_loadu_ps(bp.add(8)), _mm256_loadu_ps(bp.add(16)), _mm256_loadu_ps(bp.add(24)), _mm256_loadu_ps(bp.add(32)), _mm256_loadu_ps(bp.add(40)));
        let (wb0, wb1, wb2, wb3, wb4, wb5) = (_mm256_loadu_ps(wb), _mm256_loadu_ps(wb.add(8)), _mm256_loadu_ps(wb.add(16)), _mm256_loadu_ps(wb.add(24)), _mm256_loadu_ps(wb.add(32)), _mm256_loadu_ps(wb.add(40)));
        let (h1_ptr, xs_ptr, hm_ptr) = (h1.as_mut_ptr(), xc_sel_pad.as_mut_ptr(), hm_base.as_ptr());
        debug_assert_eq!(w.in_dim, 40);
        let w_km = w.w_km.as_ptr();

        for (i, &oi) in order.iter().enumerate() {
            let s = &doc.slots[oi as usize];
            let (cs, _) = slot_ranges[i];
            let base = hm_ptr.add(i * D_MODEL);
            let b0 = _mm256_add_ps(_mm256_loadu_ps(base), wb0);
            let b1 = _mm256_add_ps(_mm256_loadu_ps(base.add(8)), wb1);
            let b2 = _mm256_add_ps(_mm256_loadu_ps(base.add(16)), wb2);
            let b3 = _mm256_add_ps(_mm256_loadu_ps(base.add(24)), wb3);
            let b4 = _mm256_add_ps(_mm256_loadu_ps(base.add(32)), wb4);
            let b5 = _mm256_add_ps(_mm256_loadu_ps(base.add(40)), wb5);
            for (j, cand) in s.cands.iter().enumerate() {
                let c = cs + j;
                let x = cand.feats.as_ptr();
                let (mut c0, mut c1, mut c2, mut c3, mut c4, mut c5) = (b0, b1, b2, b3, b4, b5);
                let z = _mm256_setzero_ps();
                let mut mask = (_mm256_movemask_ps(_mm256_cmp_ps(_mm256_loadu_ps(x), z, _CMP_NEQ_UQ)) as u64)
                    | ((_mm256_movemask_ps(_mm256_cmp_ps(_mm256_loadu_ps(x.add(8)), z, _CMP_NEQ_UQ)) as u64) << 8)
                    | ((_mm256_movemask_ps(_mm256_cmp_ps(_mm256_loadu_ps(x.add(16)), z, _CMP_NEQ_UQ)) as u64) << 16)
                    | ((_mm256_movemask_ps(_mm256_cmp_ps(_mm256_loadu_ps(x.add(24)), z, _CMP_NEQ_UQ)) as u64) << 24)
                    | ((_mm256_movemask_ps(_mm256_cmp_ps(_mm256_loadu_ps(x.add(32)), z, _CMP_NEQ_UQ)) as u64) << 32);
                while mask != 0 {
                    let k = mask.trailing_zeros() as usize;
                    mask &= mask - 1;
                    let vx = _mm256_broadcast_ss(&*x.add(k));
                    let wpk = w_km.add(k * D_MODEL);
                    c0 = _mm256_fmadd_ps(vx, _mm256_loadu_ps(wpk), c0);
                    c1 = _mm256_fmadd_ps(vx, _mm256_loadu_ps(wpk.add(8)), c1);
                    c2 = _mm256_fmadd_ps(vx, _mm256_loadu_ps(wpk.add(16)), c2);
                    c3 = _mm256_fmadd_ps(vx, _mm256_loadu_ps(wpk.add(24)), c3);
                    c4 = _mm256_fmadd_ps(vx, _mm256_loadu_ps(wpk.add(32)), c4);
                    c5 = _mm256_fmadd_ps(vx, _mm256_loadu_ps(wpk.add(40)), c5);
                }
                ln48_store!(c0, c1, c2, c3, c4, c5, lw0, lw1, lw2, lw3, lw4, lw5, lb0, lb1, lb2, lb3, lb4, lb5, true, None::<*const f32>, h1_ptr.add(c * D_MODEL));
                let xs = xs_ptr.add(c * 16);
                for u in 0..super::XC_SEL_LEN { *xs.add(u) = cand.feats[xc_sel_cols[u]]; }
                *xs.add(13) = 0.0; *xs.add(14) = 0.0; *xs.add(15) = 0.0;
            }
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
                    gemm_tail8!(x_ptr.add(r * IN_D), y_ptr.add(r * H_D), IN_D, H_D, o, panel, b0, true, false, 6);
                    r += 6;
                }
                while r < rem {
                    gemm_tail8!(x_ptr.add(r * IN_D), y_ptr.add(r * H_D), IN_D, H_D, o, panel, b0, true, false, 1);
                    r += 1;
                }
            }
            let (w0, w1, w2, w3, w4) = (_mm256_loadu_ps(wp), _mm256_loadu_ps(wp.add(8)), _mm256_loadu_ps(wp.add(16)), _mm256_loadu_ps(wp.add(24)), _mm256_loadu_ps(wp.add(32)));
            let (b0, b1, b2, b3, b4) = (_mm256_loadu_ps(lbp), _mm256_loadu_ps(lbp.add(8)), _mm256_loadu_ps(lbp.add(16)), _mm256_loadu_ps(lbp.add(24)), _mm256_loadu_ps(lbp.add(32)));
            let (hw0, hw1, hw2, hw3, hw4) = (_mm256_loadu_ps(hp), _mm256_loadu_ps(hp.add(8)), _mm256_loadu_ps(hp.add(16)), _mm256_loadu_ps(hp.add(24)), _mm256_loadu_ps(hp.add(32)));
            for r in 0..rem {
                let yr = y_ptr.add(r * H_D);
                let (v0, v1, v2, v3, v4) = (_mm256_loadu_ps(yr), _mm256_loadu_ps(yr.add(8)), _mm256_loadu_ps(yr.add(16)), _mm256_loadu_ps(yr.add(24)), _mm256_loadu_ps(yr.add(32)));
                let vm = _mm256_set1_ps(hsum_ps_avx2(_mm256_add_ps(_mm256_add_ps(_mm256_add_ps(v0, v1), _mm256_add_ps(v2, v3)), v4)) * INV40);
                let (d0, d1, d2, d3, d4) = (_mm256_sub_ps(v0, vm), _mm256_sub_ps(v1, vm), _mm256_sub_ps(v2, vm), _mm256_sub_ps(v3, vm), _mm256_sub_ps(v4, vm));
                let mut vv = _mm256_mul_ps(d0, d0);
                vv = _mm256_fmadd_ps(d1, d1, vv); vv = _mm256_fmadd_ps(d2, d2, vv);
                vv = _mm256_fmadd_ps(d3, d3, vv); vv = _mm256_fmadd_ps(d4, d4, vv);
                let vi = rsqrt_nr_bcast_avx2(hsum_ps_avx2(vv) * INV40 + LN_EPS);
                let mut acc = _mm256_mul_ps(silu_ps_avx2(_mm256_fmadd_ps(_mm256_mul_ps(d0, vi), w0, b0)), hw0);
                acc = _mm256_fmadd_ps(silu_ps_avx2(_mm256_fmadd_ps(_mm256_mul_ps(d1, vi), w1, b1)), hw1, acc);
                acc = _mm256_fmadd_ps(silu_ps_avx2(_mm256_fmadd_ps(_mm256_mul_ps(d2, vi), w2, b2)), hw2, acc);
                acc = _mm256_fmadd_ps(silu_ps_avx2(_mm256_fmadd_ps(_mm256_mul_ps(d3, vi), w3, b3)), hw3, acc);
                acc = _mm256_fmadd_ps(silu_ps_avx2(_mm256_fmadd_ps(_mm256_mul_ps(d4, vi), w4, b4)), hw4, acc);
                *zp_all.add(base_t + r) = hsum_ps_avx2(acc) + head.bias;
            }
            base_t += rem;
        }
    }

    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn layernorm_avx2(x: &[f32], rows: usize, ln: &LayerNorm, y: &mut [f32], apply_silu: bool) {
        let dim = ln.dim;
        let (xp, yp, wp, bp) = (x.as_ptr(), y.as_mut_ptr(), ln.weight.as_ptr(), ln.bias.as_ptr());
        if dim == 48 {
            let (w0, w1, w2, w3, w4, w5) = (_mm256_loadu_ps(wp), _mm256_loadu_ps(wp.add(8)), _mm256_loadu_ps(wp.add(16)), _mm256_loadu_ps(wp.add(24)), _mm256_loadu_ps(wp.add(32)), _mm256_loadu_ps(wp.add(40)));
            let (b0, b1, b2, b3, b4, b5) = (_mm256_loadu_ps(bp), _mm256_loadu_ps(bp.add(8)), _mm256_loadu_ps(bp.add(16)), _mm256_loadu_ps(bp.add(24)), _mm256_loadu_ps(bp.add(32)), _mm256_loadu_ps(bp.add(40)));
            for t in 0..rows {
                let off = t * 48;
                let xr = xp.add(off);
                ln48_store!(
                    _mm256_loadu_ps(xr), _mm256_loadu_ps(xr.add(8)), _mm256_loadu_ps(xr.add(16)),
                    _mm256_loadu_ps(xr.add(24)), _mm256_loadu_ps(xr.add(32)), _mm256_loadu_ps(xr.add(40)),
                    w0, w1, w2, w3, w4, w5, b0, b1, b2, b3, b4, b5, apply_silu, None::<*const f32>, yp.add(off)
                );
            }
            return;
        }
        super::layernorm_scalar(x, rows, ln, y, apply_silu, None);
    }

    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn f32_head_avx2(x: &[f32], rows: usize, head: &F32Head, y: &mut [f32], accumulate: bool) {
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
            let mut r = _mm_add_ps(hsum4_avx2(a0, a1, a2, a3), vb);
            if accumulate { r = _mm_add_ps(r, _mm_loadu_ps(yp.add(t))); }
            _mm_storeu_ps(yp.add(t), r);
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
            let v = hsum_ps_avx2(acc) + head.bias;
            if accumulate { *yp.add(t) += v; } else { *yp.add(t) = v; }
            t += 1;
        }
    }

    #[inline]
    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn softmax_inplace_avx2(scores: &mut [f32], k: usize, mx: f32) -> f32 {
        let ptr = scores.as_mut_ptr();
        let vmx = _mm256_set1_ps(mx);
        let vlog2e = _mm256_set1_ps(LOG2E);
        let mut vden = _mm256_setzero_ps();
        let mut i = 0usize;
        while i + 8 <= k {
            let e = exp2_ps_avx2(_mm256_mul_ps(_mm256_sub_ps(_mm256_loadu_ps(ptr.add(i)), vmx), vlog2e));
            _mm256_storeu_ps(ptr.add(i), e);
            vden = _mm256_add_ps(vden, e);
            i += 8;
        }
        let rem = k - i;
        if rem > 0 {
            let mut tmp = [mx; 8];
            for j in 0..rem { tmp[j] = *ptr.add(i + j); }
            let mask = _mm256_castsi256_ps(_mm256_loadu_si256(TAIL_MASK8[rem].as_ptr() as *const __m256i));
            let e = _mm256_and_ps(exp2_ps_avx2(_mm256_mul_ps(_mm256_sub_ps(_mm256_loadu_ps(tmp.as_ptr()), vmx), vlog2e)), mask);
            vden = _mm256_add_ps(vden, e);
            _mm256_storeu_ps(tmp.as_mut_ptr(), e);
            for j in 0..rem { *ptr.add(i + j) = tmp[j]; }
        }
        let denom = hsum_ps_avx2(vden);
        let inv_den = denom.recip();
        let vinv = _mm256_set1_ps(inv_den);
        i = 0;
        while i + 8 <= k {
            _mm256_storeu_ps(ptr.add(i), _mm256_mul_ps(_mm256_loadu_ps(ptr.add(i)), vinv));
            i += 8;
        }
        while i < k { *ptr.add(i) *= inv_den; i += 1; }
        denom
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

    /// Zero-port-5 aligned-broadcast AVX2 4-head set attention (`shift` subtracts `m1_end`).
    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn set_attention_avx2(qkv: &[f32], slot_ranges: &[(usize, usize)], shift: usize, out: &mut [f32]) {
        macro_rules! accum_half8_4q {
            ($a08:ident, $a18:ident, $a28:ident, $a38:ident, $a04_14:ident, $a24_34:ident,
             $wb:expr, $vp:expr, $cnt:expr) => {{
                let wbp: *const f32 = $wb;
                macro_rules! ov {
                    ($r:expr) => {{
                        let vr = $vp.add($r * 144);
                        let v8 = _mm256_loadu_ps(vr);
                        let v4 = _mm256_broadcast_ps(&*(vr.add(8) as *const __m128));
                        let b0 = _mm256_broadcast_ss(&*wbp.add($r));
                        let b1 = _mm256_broadcast_ss(&*wbp.add(8 + $r));
                        $a08 = _mm256_fmadd_ps(b0, v8, $a08);
                        $a18 = _mm256_fmadd_ps(b1, v8, $a18);
                        $a04_14 = _mm256_fmadd_ps(_mm256_blend_ps(b0, b1, 0xF0), v4, $a04_14);
                        let b2 = _mm256_broadcast_ss(&*wbp.add(16 + $r));
                        let b3 = _mm256_broadcast_ss(&*wbp.add(24 + $r));
                        $a28 = _mm256_fmadd_ps(b2, v8, $a28);
                        $a38 = _mm256_fmadd_ps(b3, v8, $a38);
                        $a24_34 = _mm256_fmadd_ps(_mm256_blend_ps(b2, b3, 0xF0), v4, $a24_34);
                    }};
                }
                ov!(0);
                if $cnt > 1 { ov!(1); }
                if $cnt > 2 { ov!(2); }
                if $cnt > 3 { ov!(3); }
                if $cnt > 4 { ov!(4); }
                if $cnt > 5 { ov!(5); }
                if $cnt > 6 { ov!(6); }
                if $cnt > 7 { ov!(7); }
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
                ov1!(0);
                if $cnt > 1 { ov1!(1); }
                if $cnt > 2 { ov1!(2); }
                if $cnt > 3 { ov1!(3); }
                if $cnt > 4 { ov1!(4); }
                if $cnt > 5 { ov1!(5); }
                if $cnt > 6 { ov1!(6); }
                if $cnt > 7 { ov1!(7); }
            }};
        }

        let neg_inf = _mm256_set1_ps(-1e30_f32);
        let (qkv_ptr, out_ptr) = (qkv.as_ptr(), out.as_mut_ptr());
        let mut scores_heap = Vec::new();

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
                let mut kt = [[0.0f32; 8]; D_HEAD];
                macro_rules! sm8 { ($s:expr) => {{
                    let e = _mm256_and_ps(exp2_ps_avx2(_mm256_sub_ps($s, hmax_bcast_avx2(_mm256_blendv_ps(neg_inf, $s, mask)))), mask);
                    _mm256_mul_ps(e, rcp_nr_avx2(hsum_bcast_avx2(e)))
                }}; }
                for h in 0..N_HEADS {
                    let (q_off, k_off, v_off) = (h * D_HEAD, D_MODEL + h * D_HEAD, 2 * D_MODEL + h * D_HEAD);
                    for b in 0..k {
                        let kb = qkv_ptr.add((cs + b) * 144 + k_off);
                        for d in 0..D_HEAD { kt[d][b] = *kb.add(d); }
                    }
                    let vbase = qkv_ptr.add(cs * 144 + v_off);
                    let mut a = 0usize;
                    while a + 4 <= k {
                        let qa0 = qkv_ptr.add((cs + a) * 144 + q_off);
                        let (qa1, qa2, qa3) = (qa0.add(144), qa0.add(288), qa0.add(432));
                        let (mut s0, mut s1, mut s2, mut s3) = (_mm256_setzero_ps(), _mm256_setzero_ps(), _mm256_setzero_ps(), _mm256_setzero_ps());
                        for d in 0..D_HEAD {
                            let vk = _mm256_loadu_ps(kt[d].as_ptr());
                            s0 = _mm256_fmadd_ps(_mm256_broadcast_ss(&*qa0.add(d)), vk, s0);
                            s1 = _mm256_fmadd_ps(_mm256_broadcast_ss(&*qa1.add(d)), vk, s1);
                            s2 = _mm256_fmadd_ps(_mm256_broadcast_ss(&*qa2.add(d)), vk, s2);
                            s3 = _mm256_fmadd_ps(_mm256_broadcast_ss(&*qa3.add(d)), vk, s3);
                        }
                        let (w0, w1, w2, w3) = (sm8!(s0), sm8!(s1), sm8!(s2), sm8!(s3));
                        let mut wbuf = AlignedUninit::<32>::uninit();
                        let wbp = wbuf.as_mut_ptr();
                        _mm256_store_ps(wbp, w0);
                        _mm256_store_ps(wbp.add(8), w1);
                        _mm256_store_ps(wbp.add(16), w2);
                        _mm256_store_ps(wbp.add(24), w3);
                        let (mut a08, mut a18, mut a28, mut a38) = (_mm256_setzero_ps(), _mm256_setzero_ps(), _mm256_setzero_ps(), _mm256_setzero_ps());
                        let (mut a04_14, mut a24_34) = (_mm256_setzero_ps(), _mm256_setzero_ps());
                        accum_half8_4q!(a08, a18, a28, a38, a04_14, a24_34, wbp, vbase, k);
                        let (o0, o1, o2, o3) = (
                            out_ptr.add((cs + a) * D_MODEL + q_off), out_ptr.add((cs + a + 1) * D_MODEL + q_off),
                            out_ptr.add((cs + a + 2) * D_MODEL + q_off), out_ptr.add((cs + a + 3) * D_MODEL + q_off),
                        );
                        _mm256_storeu_ps(o0, a08); _mm_storeu_ps(o0.add(8), _mm256_castps256_ps128(a04_14));
                        _mm256_storeu_ps(o1, a18); _mm_storeu_ps(o1.add(8), _mm256_extractf128_ps(a04_14, 1));
                        _mm256_storeu_ps(o2, a28); _mm_storeu_ps(o2.add(8), _mm256_castps256_ps128(a24_34));
                        _mm256_storeu_ps(o3, a38); _mm_storeu_ps(o3.add(8), _mm256_extractf128_ps(a24_34, 1));
                        a += 4;
                    }
                    while a < k {
                        let qa0 = qkv_ptr.add((cs + a) * 144 + q_off);
                        let mut s0 = _mm256_setzero_ps();
                        for d in 0..D_HEAD { s0 = _mm256_fmadd_ps(_mm256_broadcast_ss(&*qa0.add(d)), _mm256_loadu_ps(kt[d].as_ptr()), s0); }
                        let (mut a8, mut a4) = (_mm256_setzero_ps(), _mm_setzero_ps());
                        accum_half8_1q!(a8, a4, sm8!(s0), vbase, k);
                        let o0 = out_ptr.add((cs + a) * D_MODEL + q_off);
                        _mm256_storeu_ps(o0, a8); _mm_storeu_ps(o0.add(8), a4);
                        a += 1;
                    }
                }
                continue;
            }
            if k <= 16 {
                let rem = k - 8;
                let mask1 = _mm256_castsi256_ps(_mm256_loadu_si256(TAIL_MASK8[rem].as_ptr() as *const __m256i));
                let mut kt0 = [[0.0f32; 8]; D_HEAD];
                let mut kt1 = [[0.0f32; 8]; D_HEAD];
                macro_rules! sm16 { ($sa:expr, $sb:expr) => {{
                    let vmx = hmax_bcast_avx2(_mm256_max_ps($sa, _mm256_blendv_ps(neg_inf, $sb, mask1)));
                    let ea = exp2_ps_avx2(_mm256_sub_ps($sa, vmx));
                    let eb = _mm256_and_ps(exp2_ps_avx2(_mm256_sub_ps($sb, vmx)), mask1);
                    let inv = rcp_nr_avx2(hsum_bcast_avx2(_mm256_add_ps(ea, eb)));
                    (_mm256_mul_ps(ea, inv), _mm256_mul_ps(eb, inv))
                }}; }
                for h in 0..N_HEADS {
                    let (q_off, k_off, v_off) = (h * D_HEAD, D_MODEL + h * D_HEAD, 2 * D_MODEL + h * D_HEAD);
                    for b in 0..8 { let kb = qkv_ptr.add((cs + b) * 144 + k_off); for d in 0..D_HEAD { kt0[d][b] = *kb.add(d); } }
                    for b in 8..k { let kb = qkv_ptr.add((cs + b) * 144 + k_off); for d in 0..D_HEAD { kt1[d][b - 8] = *kb.add(d); } }
                    let vbase = qkv_ptr.add(cs * 144 + v_off);
                    let mut a = 0usize;
                    while a + 4 <= k {
                        let qa0 = qkv_ptr.add((cs + a) * 144 + q_off);
                        let (qa1, qa2, qa3) = (qa0.add(144), qa0.add(288), qa0.add(432));
                        let (mut s00, mut s01, mut s10, mut s11) = (_mm256_setzero_ps(), _mm256_setzero_ps(), _mm256_setzero_ps(), _mm256_setzero_ps());
                        let (mut s20, mut s21, mut s30, mut s31) = (_mm256_setzero_ps(), _mm256_setzero_ps(), _mm256_setzero_ps(), _mm256_setzero_ps());
                        for d in 0..D_HEAD {
                            let (vk0, vk1) = (_mm256_loadu_ps(kt0[d].as_ptr()), _mm256_loadu_ps(kt1[d].as_ptr()));
                            let q0 = _mm256_broadcast_ss(&*qa0.add(d)); s00 = _mm256_fmadd_ps(q0, vk0, s00); s01 = _mm256_fmadd_ps(q0, vk1, s01);
                            let q1 = _mm256_broadcast_ss(&*qa1.add(d)); s10 = _mm256_fmadd_ps(q1, vk0, s10); s11 = _mm256_fmadd_ps(q1, vk1, s11);
                            let q2 = _mm256_broadcast_ss(&*qa2.add(d)); s20 = _mm256_fmadd_ps(q2, vk0, s20); s21 = _mm256_fmadd_ps(q2, vk1, s21);
                            let q3 = _mm256_broadcast_ss(&*qa3.add(d)); s30 = _mm256_fmadd_ps(q3, vk0, s30); s31 = _mm256_fmadd_ps(q3, vk1, s31);
                        }
                        let ((w0a, w0b), (w1a, w1b), (w2a, w2b), (w3a, w3b)) = (sm16!(s00, s01), sm16!(s10, s11), sm16!(s20, s21), sm16!(s30, s31));
                        let mut wa_buf = AlignedUninit::<32>::uninit();
                        let mut wb_buf = AlignedUninit::<32>::uninit();
                        let (wap, wbp) = (wa_buf.as_mut_ptr(), wb_buf.as_mut_ptr());
                        _mm256_store_ps(wap, w0a);
                        _mm256_store_ps(wap.add(8), w1a);
                        _mm256_store_ps(wap.add(16), w2a);
                        _mm256_store_ps(wap.add(24), w3a);
                        _mm256_store_ps(wbp, w0b);
                        _mm256_store_ps(wbp.add(8), w1b);
                        _mm256_store_ps(wbp.add(16), w2b);
                        _mm256_store_ps(wbp.add(24), w3b);
                        let (mut a08, mut a18, mut a28, mut a38) = (_mm256_setzero_ps(), _mm256_setzero_ps(), _mm256_setzero_ps(), _mm256_setzero_ps());
                        let (mut a04_14, mut a24_34) = (_mm256_setzero_ps(), _mm256_setzero_ps());
                        accum_half8_4q!(a08, a18, a28, a38, a04_14, a24_34, wap, vbase, 8);
                        accum_half8_4q!(a08, a18, a28, a38, a04_14, a24_34, wbp, vbase.add(8 * 144), rem);
                        let (o0, o1, o2, o3) = (
                            out_ptr.add((cs + a) * D_MODEL + q_off), out_ptr.add((cs + a + 1) * D_MODEL + q_off),
                            out_ptr.add((cs + a + 2) * D_MODEL + q_off), out_ptr.add((cs + a + 3) * D_MODEL + q_off),
                        );
                        _mm256_storeu_ps(o0, a08); _mm_storeu_ps(o0.add(8), _mm256_castps256_ps128(a04_14));
                        _mm256_storeu_ps(o1, a18); _mm_storeu_ps(o1.add(8), _mm256_extractf128_ps(a04_14, 1));
                        _mm256_storeu_ps(o2, a28); _mm_storeu_ps(o2.add(8), _mm256_castps256_ps128(a24_34));
                        _mm256_storeu_ps(o3, a38); _mm_storeu_ps(o3.add(8), _mm256_extractf128_ps(a24_34, 1));
                        a += 4;
                    }
                    while a < k {
                        let qa0 = qkv_ptr.add((cs + a) * 144 + q_off);
                        let (mut sa, mut sb) = (_mm256_setzero_ps(), _mm256_setzero_ps());
                        for d in 0..D_HEAD {
                            let q0 = _mm256_broadcast_ss(&*qa0.add(d));
                            sa = _mm256_fmadd_ps(q0, _mm256_loadu_ps(kt0[d].as_ptr()), sa);
                            sb = _mm256_fmadd_ps(q0, _mm256_loadu_ps(kt1[d].as_ptr()), sb);
                        }
                        let (wa, wb) = sm16!(sa, sb);
                        let (mut a8, mut a4) = (_mm256_setzero_ps(), _mm_setzero_ps());
                        accum_half8_1q!(a8, a4, wa, vbase, 8);
                        accum_half8_1q!(a8, a4, wb, vbase.add(8 * 144), rem);
                        let o0 = out_ptr.add((cs + a) * D_MODEL + q_off);
                        _mm256_storeu_ps(o0, a8); _mm_storeu_ps(o0.add(8), a4);
                        a += 1;
                    }
                }
                continue;
            }

            // General fallback for synthetic k > 16 (W_q already includes scale * log2(e))
            scores_heap.resize(k, 0.0);
            let ln2 = core::f32::consts::LN_2;
            let (vs8, vs4) = (_mm256_set1_ps(ln2), _mm_set1_ps(ln2));
            for h in 0..N_HEADS {
                let (q_off, k_off, v_off) = (h * D_HEAD, D_MODEL + h * D_HEAD, 2 * D_MODEL + h * D_HEAD);
                for a in 0..k {
                    let qa = qkv_ptr.add((cs + a) * 144 + q_off);
                    let (qa8, qa4) = (_mm256_mul_ps(_mm256_loadu_ps(qa), vs8), _mm_mul_ps(_mm_loadu_ps(qa.add(8)), vs4));
                    let mut mx = f32::NEG_INFINITY;
                    for b in 0..k {
                        let s4 = partial12(qa8, qa4, qkv_ptr.add((cs + b) * 144 + k_off));
                        let sh = _mm_movehdup_ps(s4);
                        let s2 = _mm_add_ps(s4, sh);
                        let sc = _mm_cvtss_f32(_mm_add_ss(s2, _mm_movehl_ps(sh, s2)));
                        scores_heap[b] = sc;
                        if sc > mx { mx = sc; }
                    }
                    let _ = softmax_inplace_avx2(&mut scores_heap[..k], k, mx);
                    let (mut a8, mut a4) = (_mm256_setzero_ps(), _mm_setzero_ps());
                    for b in 0..k {
                        let w = _mm256_broadcast_ss(&scores_heap[b]);
                        let vb = qkv_ptr.add((cs + b) * 144 + v_off);
                        a8 = _mm256_fmadd_ps(w, _mm256_loadu_ps(vb), a8);
                        a4 = _mm_fmadd_ps(_mm256_castps256_ps128(w), _mm_loadu_ps(vb.add(8)), a4);
                    }
                    let dst = out_ptr.add((cs + a) * D_MODEL + q_off);
                    _mm256_storeu_ps(dst, a8); _mm_storeu_ps(dst.add(8), a4);
                }
            }
        }
    }

    /// Accumulate `h_win[0..48]` AND contiguous `w_xc[0..16]` in registers with zero indirect gathers!
    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn weighted_pool48_xc16_avx2(
        h_cur: &[f32],
        xc_sel_pad: &[f32],
        p_rank: &[f32],
        cs: usize,
        ce: usize,
        hw_dst: &mut [f32],
        wxc_dst: &mut [f32; 16],
    ) {
        let (mut h0, mut h1, mut h2, mut h3, mut h4, mut h5) = (
            _mm256_setzero_ps(), _mm256_setzero_ps(), _mm256_setzero_ps(),
            _mm256_setzero_ps(), _mm256_setzero_ps(), _mm256_setzero_ps(),
        );
        let (mut x0, mut x1) = (_mm256_setzero_ps(), _mm256_setzero_ps());
        let mut hp = h_cur.as_ptr().add(cs * D_MODEL);
        let mut xp = xc_sel_pad.as_ptr().add(cs * 16);
        let pp = p_rank.as_ptr();
        for c in cs..ce {
            let vp = _mm256_broadcast_ss(&*pp.add(c));
            h0 = _mm256_fmadd_ps(vp, _mm256_loadu_ps(hp), h0);
            h1 = _mm256_fmadd_ps(vp, _mm256_loadu_ps(hp.add(8)), h1);
            h2 = _mm256_fmadd_ps(vp, _mm256_loadu_ps(hp.add(16)), h2);
            h3 = _mm256_fmadd_ps(vp, _mm256_loadu_ps(hp.add(24)), h3);
            h4 = _mm256_fmadd_ps(vp, _mm256_loadu_ps(hp.add(32)), h4);
            h5 = _mm256_fmadd_ps(vp, _mm256_loadu_ps(hp.add(40)), h5);
            x0 = _mm256_fmadd_ps(vp, _mm256_loadu_ps(xp), x0);
            x1 = _mm256_fmadd_ps(vp, _mm256_loadu_ps(xp.add(8)), x1);
            hp = hp.add(D_MODEL);
            xp = xp.add(16);
        }
        let hd = hw_dst.as_mut_ptr();
        _mm256_storeu_ps(hd, h0); _mm256_storeu_ps(hd.add(8), h1); _mm256_storeu_ps(hd.add(16), h2);
        _mm256_storeu_ps(hd.add(24), h3); _mm256_storeu_ps(hd.add(32), h4); _mm256_storeu_ps(hd.add(40), h5);
        _mm256_storeu_ps(wxc_dst.as_mut_ptr(), x0); _mm256_storeu_ps(wxc_dst.as_mut_ptr().add(8), x1);
    }
}

// ---------------------------------------------------------------------------
// Dispatch Wrappers & k=1 Fused SetAttentionBlock
// ---------------------------------------------------------------------------

#[inline]
fn run_linear_out48_bias(avx: bool, x: &[f32], rows: usize, w: &PackedLinear, y: &mut [f32]) {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    if avx { unsafe { avx2::linear_out48_bias_avx2(x, rows, w, y) }; return; }
    let _ = avx;
    linear_scalar(x, rows, w, y, false, false);
}

#[inline]
fn run_linear_k48_nobias<const OUT_DIM: usize, const ACC: bool>(avx: bool, x: &[f32], rows: usize, w: &PackedLinear, y: &mut [f32]) {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    if avx { unsafe { avx2::linear_k48_nobias_avx2::<OUT_DIM, ACC>(x, rows, w, y) }; return; }
    let _ = avx;
    linear_scalar(x, rows, w, y, ACC, false);
}

#[inline]
fn run_layernorm(avx: bool, x: &[f32], rows: usize, ln: &LayerNorm, y: &mut [f32], apply_silu: bool) {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    if avx { unsafe { avx2::layernorm_avx2(x, rows, ln, y, apply_silu) }; return; }
    let _ = avx;
    layernorm_scalar(x, rows, ln, y, apply_silu, None);
}

#[inline]
fn run_f32_head(avx: bool, x: &[f32], rows: usize, head: &F32Head, y: &mut [f32], accumulate: bool) {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    if avx { unsafe { avx2::f32_head_avx2(x, rows, head, y, accumulate) }; return; }
    let _ = avx;
    f32_head_scalar(x, rows, head, y, accumulate);
}

#[inline]
fn run_set_attention(avx: bool, qkv: &[f32], slot_ranges: &[(usize, usize)], shift: usize, out: &mut [f32]) {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    if avx { unsafe { avx2::set_attention_avx2(qkv, slot_ranges, shift, out) }; return; }
    let _ = avx;
    set_attention_scalar(qkv, slot_ranges, shift, out);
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
) {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    if avx {
        unsafe {
            avx2::c_enc_sparse_avx2(
                doc, order, slot_ranges, hm_base, &weights.c_enc_xc, &weights.c_enc_ln0,
                &weights.xc_sel_cols, h1, xc_sel_pad,
            );
        }
        return;
    }
    let _ = avx;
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
        }
    }
}

#[inline]
fn run_g_proj_fused(avx: bool, g_in: &[f32], h1: &[f32], rows: usize, w: &PackedLinear, ln: &LayerNorm, out: &mut [f32]) {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    if avx { unsafe { avx2::g_proj_fused_avx2(g_in, h1, rows, w, ln, out) }; return; }
    let _ = avx;
    let mut ln_s = vec![0.0f32; rows * D_MODEL];
    linear_scalar(g_in, rows, w, &mut ln_s, false, false);
    layernorm_scalar(&ln_s, rows, ln, out, true, Some(h1));
}

#[inline]
fn run_softmax_inplace(avx: bool, buf: &mut [f32], mx: f32) -> f32 {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    if avx { return unsafe { avx2::softmax_inplace_avx2(buf, buf.len(), mx) }; }
    let _ = avx;
    softmax_inplace_scalar(buf, mx)
}

#[inline]
fn run_weighted_pool48_xc16(avx: bool, h_cur: &[f32], xc_sel_pad: &[f32], p_rank: &[f32], cs: usize, ce: usize, hw: &mut [f32], w_xc: &mut [f32; 16]) {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    if avx { unsafe { avx2::weighted_pool48_xc16_avx2(h_cur, xc_sel_pad, p_rank, cs, ce, hw, w_xc) }; return; }
    let _ = avx;
    weighted_pool48_xc16_scalar(h_cur, xc_sel_pad, p_rank, cs, ce, hw, w_xc);
}

#[inline]
fn run_ln1p_g_in_inplace(avx: bool, slice: &mut [f32]) {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    if avx { unsafe { avx2::ln1p_g_in_inplace_avx2(slice) }; return; }
    let _ = avx;
    for (idx, v) in slice.iter_mut().enumerate() {
        let lv = fast_ln1p(*v);
        *v = if idx % 10 == 8 { lv * 0.25 } else { lv };
    }
}

#[inline]
fn run_gate_mlp_fused(avx: bool, gate_in: &[f32], rows: usize, w: &PackedLinear, ln: &LayerNorm, head: &F32Head, z_out: &mut [f32]) {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    if avx { unsafe { avx2::gate_mlp_fused_avx2(gate_in, rows, w, ln, head, z_out) }; return; }
    let _ = avx;
    let mut tmp = vec![0.0f32; rows * GATE_HIDDEN];
    let mut h_buf = vec![0.0f32; rows * GATE_HIDDEN];
    linear_scalar(gate_in, rows, w, &mut tmp, false, false);
    layernorm_scalar(&tmp, rows, ln, &mut h_buf, true, None);
    f32_head_scalar(&h_buf, rows, head, z_out, false);
}

#[inline]
fn run_ffn_fused(
    avx: bool,
    h: &mut [f32],
    rows: usize,
    blk: &SetAttnWeights,
    rank_head: Option<(&F32Head, Option<&[f32]>, &mut [f32])>,
) {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    if avx { unsafe { avx2::ffn_fused_avx2(h, rows, blk, rank_head) }; return; }
    let _ = avx;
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
        let mut ln_buf = AlignedUninit::<{ QKV_CAP * D_MODEL }>::uninit();
        let mut qkv_buf = AlignedUninit::<{ QKV_CAP * 3 * D_MODEL }>::uninit();
        let mut attn_buf = AlignedUninit::<{ QKV_CAP * D_MODEL }>::uninit();

        // 1. `k == 1` partition: chunked L1D-resident `ln1 -> w_ov` (zero attention!)
        if m1_end > 0 {
            let t0 = (PROFILED && prof_gemm_attn.is_some()).then(std::time::Instant::now);
            let mut base = 0usize;
            while base < m1_end {
                let rem = (m1_end - base).min(QKV_CAP);
                let hs = &mut h[base * D_MODEL..(base + rem) * D_MODEL];
                let ln_s = unsafe { ln_buf.as_mut_slice(rem * D_MODEL) };
                run_layernorm(avx, hs, rem, &blk.ln1, ln_s, false);
                run_linear_k48_nobias::<48, true>(avx, ln_s, rem, &blk.w_ov, hs);
                base += rem;
            }
            if let (Some(t), Some((tg, _))) = (t0, prof_gemm_attn.as_mut()) { **tg += t.elapsed().as_secs_f64(); }
        }

        // 2. `k >= 2` partition: exact slot-boundary groups `<= QKV_CAP` keep `ln1`, `qkv`, and `attn_out` hot in L1/L2!
        let mut si = m1_end;
        let ns = slot_ranges.len();
        let (mut ln_cold, mut qkv_cold, mut attn_cold) = (Vec::new(), Vec::new(), Vec::new());
        while si < ns {
            let cs0 = slot_ranges[si].0;
            let mut sj = si + 1;
            while sj < ns && slot_ranges[sj].1 - cs0 <= QKV_CAP { sj += 1; }
            let rows = slot_ranges[sj - 1].1 - cs0;
            let hs = &mut h[cs0 * D_MODEL..(cs0 + rows) * D_MODEL];
            let (ln_s, qkv_s, attn_s) = if rows <= QKV_CAP {
                unsafe {
                    (
                        ln_buf.as_mut_slice(rows * D_MODEL),
                        qkv_buf.as_mut_slice(rows * 3 * D_MODEL),
                        attn_buf.as_mut_slice(rows * D_MODEL),
                    )
                }
            } else {
                ln_cold.resize(rows * D_MODEL, 0.0);
                qkv_cold.resize(rows * 3 * D_MODEL, 0.0);
                attn_cold.resize(rows * D_MODEL, 0.0);
                (&mut ln_cold[..rows * D_MODEL], &mut qkv_cold[..rows * 3 * D_MODEL], &mut attn_cold[..rows * D_MODEL])
            };

            let t0 = (PROFILED && prof_gemm_attn.is_some()).then(std::time::Instant::now);
            run_layernorm(avx, hs, rows, &blk.ln1, ln_s, false);
            run_linear_k48_nobias::<144, false>(avx, ln_s, rows, &blk.qkv, qkv_s);
            if let (Some(t), Some((tg, _))) = (t0, prof_gemm_attn.as_mut()) { **tg += t.elapsed().as_secs_f64(); }

            let t1 = (PROFILED && prof_gemm_attn.is_some()).then(std::time::Instant::now);
            run_set_attention(avx, qkv_s, &slot_ranges[si..sj], cs0, attn_s);
            if let (Some(t), Some((_, ta))) = (t1, prof_gemm_attn.as_mut()) { **ta += t.elapsed().as_secs_f64(); }

            let t2 = (PROFILED && prof_gemm_attn.is_some()).then(std::time::Instant::now);
            run_linear_k48_nobias::<48, true>(avx, attn_s, rows, &blk.proj, hs);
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

fn precompute_graph_indices(doc: &ResidualDoc, m: usize, scratch: &mut ResKernelScratch) {
    let mut max_sent = doc.n_sents as usize;
    let mut max_para = doc.n_paras as usize;
    let mut max_term = doc.n_terms as usize;
    for s in &doc.slots {
        max_sent = max_sent.max(s.sent_id as usize + 1);
        max_para = max_para.max(s.para_id as usize + 1);
        max_term = max_term.max(s.term_id as usize + 1);
    }
    scratch.sent_cnt_vec.clear(); scratch.sent_cnt_vec.resize(max_sent.max(1), 0);
    scratch.para_cnt_vec.clear(); scratch.para_cnt_vec.resize(max_para.max(1) + 1, 0);
    scratch.term_cnt_vec.clear(); scratch.term_cnt_vec.resize(max_term.max(1), 0);
    scratch.para_id_map.clear(); scratch.para_id_map.resize(max_para.max(1), u32::MAX);
    scratch.term_id_map.clear(); scratch.term_id_map.resize(max_term.max(1), 0);

    clear_fx_map(&mut scratch.note_cnt_map); clear_fx_map(&mut scratch.quote_cnt_map); clear_fx_map(&mut scratch.run_cnt_map);
    clear_fx_map(&mut scratch.sent_map); clear_fx_map(&mut scratch.para_map); clear_fx_map(&mut scratch.note_map);
    clear_fx_map(&mut scratch.quote_map); clear_fx_map(&mut scratch.term_map); clear_fx_map(&mut scratch.run_map);

    let n = scratch.order.len();
    scratch.para_dense.clear(); scratch.para_dense.resize(n, 0);
    scratch.term_dense.clear(); scratch.term_dense.resize(n, 0);
    scratch.para_cnt.clear();
    scratch.term_cnt.clear(); scratch.term_cnt.push(0);
    scratch.g_idx.clear(); scratch.g_idx.resize(m, [0u32; 8]);

    let (mut n_pd, mut n_td) = (0u32, 1u32);
    for i in 0..n {
        let slot = &doc.slots[scratch.order[i] as usize];
        let (sid, pid, tid) = (slot.sent_id as usize, slot.para_id as usize, slot.term_id as usize);
        scratch.sent_cnt_vec[sid] += 1;
        scratch.para_cnt_vec[pid] += 1;
        if tid > 0 {
            scratch.term_cnt_vec[tid] += 1;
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
    if scratch.para_cnt.is_empty() { scratch.para_cnt.push(0); }

    let (mut n_sent, mut n_para, mut n_note, mut n_quote, mut n_term, mut n_run) = (1u32, 1u32, 1u32, 1u32, 1u32, 1u32);
    #[inline(always)]
    fn intern(map: &mut FxMap<u64, u32>, counter: &mut u32, key: u64) -> u32 {
        *map.entry(key).or_insert_with(|| { let id = *counter; *counter += 1; id })
    }

    for i in 0..n {
        let slot = &doc.slots[scratch.order[i] as usize];
        let (cs, _) = scratch.slot_ranges[i];
        let pid = slot.para_id as usize;
        let act_sent = scratch.sent_cnt_vec[slot.sent_id as usize] > 1;
        let act_para = scratch.para_cnt_vec[pid] > 1 || scratch.para_cnt_vec[pid + 1] > 0;
        let act_note = slot.note_id >= 0 && (scratch.note_cnt_map.get(&(slot.note_id as u32)).copied().unwrap_or(0) > 1
            || scratch.note_cnt_map.contains_key(&((slot.note_id as u32) + 1)));
        let act_quote = slot.quote_id >= 0 && scratch.quote_cnt_map.get(&(slot.quote_id as u32)).copied().unwrap_or(0) > 1;
        let act_term = slot.term_id > 0 && scratch.term_cnt_vec[slot.term_id as usize] > 1;
        let act_run = slot.pin_run_id > 0 && scratch.run_cnt_map.get(&slot.pin_run_id).copied().unwrap_or(0) > 1;
        if !(act_sent || act_para || act_note || act_quote || act_term || act_run) { continue; }
        for (j, cand) in slot.cands.iter().enumerate() {
            let aid = cand.auth_id;
            let gi = &mut scratch.g_idx[cs + j];
            if act_sent { gi[0] = intern(&mut scratch.sent_map, &mut n_sent, pack_pair(slot.sent_id, aid)); }
            if act_para { gi[1] = intern(&mut scratch.para_map, &mut n_para, pack_pair(slot.para_id, aid)); }
            if act_note { gi[3] = intern(&mut scratch.note_map, &mut n_note, pack_pair(slot.note_id as u32, aid)); }
            if act_quote { gi[5] = intern(&mut scratch.quote_map, &mut n_quote, pack_pair(slot.quote_id as u32, aid)); }
            if act_term { gi[6] = intern(&mut scratch.term_map, &mut n_term, pack_pair(slot.term_id, aid)); }
            if act_run { gi[7] = intern(&mut scratch.run_map, &mut n_run, pack_pair(slot.pin_run_id, aid)); }
        }
    }
    for i in 0..n {
        let slot = &doc.slots[scratch.order[i] as usize];
        let (cs, _) = scratch.slot_ranges[i];
        let check_pp = slot.para_id > 0 && scratch.para_cnt_vec[slot.para_id as usize - 1] > 0;
        let check_np = slot.note_id >= 1 && scratch.note_cnt_map.contains_key(&((slot.note_id - 1) as u32));
        if !check_pp && !check_np { continue; }
        for (j, cand) in slot.cands.iter().enumerate() {
            let aid = cand.auth_id;
            if check_pp { if let Some(&idx) = scratch.para_map.get(&pack_pair(slot.para_id - 1, aid)) { scratch.g_idx[cs + j][2] = idx; } }
            if check_np { if let Some(&idx) = scratch.note_map.get(&pack_pair((slot.note_id - 1) as u32, aid)) { scratch.g_idx[cs + j][4] = idx; } }
        }
    }
    scratch.g_n_pairs = [n_sent as usize, n_para as usize, n_note as usize, n_quote as usize, n_term as usize, n_run as usize];
    scratch.n_paras_dense = (n_pd as usize).max(1);
    scratch.n_terms_dense = n_td as usize;
}

fn build_graph_cand_feats(avx: bool, doc: &ResidualDoc, m: usize, scratch: &mut ResKernelScratch) {
    let [n_sent, n_para, n_note, n_quote, n_term, n_run] = scratch.g_n_pairs;
    let n_auths = (doc.n_auths as usize).max(1);
    let n = scratch.order.len();

    scratch.t_sent.clear(); scratch.t_sent.resize(n_sent, 0.0);
    scratch.t_para.clear(); scratch.t_para.resize(n_para, 0.0);
    scratch.t_note.clear(); scratch.t_note.resize(n_note, 0.0);
    scratch.t_quote.clear(); scratch.t_quote.resize(n_quote, 0.0);
    scratch.t_term.clear(); scratch.t_term.resize(n_term, 0.0);
    scratch.t_run.clear(); scratch.t_run.resize(n_run, 0.0);
    scratch.doc_tot.clear(); scratch.doc_tot.resize(n_auths, 0.0);
    scratch.para_slot_tot.clear(); scratch.para_slot_tot.resize(scratch.n_paras_dense, 0.0);

    for i in 0..n {
        let slot = &doc.slots[scratch.order[i] as usize];
        let (cs, _) = scratch.slot_ranges[i];
        let pg = scratch.p_g[i];
        scratch.para_slot_tot[scratch.para_dense[i] as usize] += pg;
        for (j, cand) in slot.cands.iter().enumerate() {
            let c = cs + j;
            let pj = pg * scratch.p_rank[c];
            scratch.p_joint[c] = pj;
            let aid = cand.auth_id as usize;
            if aid < n_auths { scratch.doc_tot[aid] += pj; }
            let gi = scratch.g_idx[c];
            if gi[0] != 0 { scratch.t_sent[gi[0] as usize] += pj; }
            if gi[1] != 0 { scratch.t_para[gi[1] as usize] += pj; }
            if gi[3] != 0 { scratch.t_note[gi[3] as usize] += pj; }
            if gi[5] != 0 { scratch.t_quote[gi[5] as usize] += pj; }
            if gi[6] != 0 { scratch.t_term[gi[6] as usize] += pj; }
            if gi[7] != 0 { scratch.t_run[gi[7] as usize] += pj; }
        }
    }

    for i in 0..n {
        let slot = &doc.slots[scratch.order[i] as usize];
        let (cs, _) = scratch.slot_ranges[i];
        let pg = scratch.p_g[i];
        let p_tot_val = scratch.para_slot_tot[scratch.para_dense[i] as usize];
        for (j, cand) in slot.cands.iter().enumerate() {
            let c = cs + j;
            let pj = scratch.p_joint[c];
            let gi = scratch.g_idx[c];
            let aid = cand.auth_id as usize;
            let g_sent = if gi[0] != 0 { (scratch.t_sent[gi[0] as usize] - pj).max(0.0) } else { 0.0 };
            let g_para = if gi[1] != 0 { (scratch.t_para[gi[1] as usize] - pj).max(0.0) } else { 0.0 };
            let g_prevp = if gi[2] != 0 { scratch.t_para[gi[2] as usize] } else { 0.0 };
            let g_note = if gi[3] != 0 { (scratch.t_note[gi[3] as usize] - pj).max(0.0) } else { 0.0 };
            let g_pnote = if gi[4] != 0 { scratch.t_note[gi[4] as usize] } else { 0.0 };
            let g_quote = if gi[5] != 0 { (scratch.t_quote[gi[5] as usize] - pj).max(0.0) } else { 0.0 };
            let g_term = if gi[6] != 0 { (scratch.t_term[gi[6] as usize] - pj).max(0.0) } else { 0.0 };
            let g_run = if gi[7] != 0 { (scratch.t_run[gi[7] as usize] - pj).max(0.0) } else { 0.0 };
            let g_doc = if aid < n_auths { (scratch.doc_tot[aid] - pj).max(0.0) } else { 0.0 };
            let para_other = (p_tot_val - pg - g_para).max(0.0);

            let out = &mut scratch.g_in[c * 10..c * 10 + 10];
            out[0] = g_sent;
            out[1] = g_para;
            out[2] = g_prevp;
            out[3] = g_note;
            out[4] = g_pnote;
            out[5] = g_quote;
            out[6] = g_term;
            out[7] = g_run;
            out[8] = g_doc;
            out[9] = para_other;
        }
    }
    run_ln1p_g_in_inplace(avx, &mut scratch.g_in[..m * 10]);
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
        if copy_id_e { gi[118..128].copy_from_slice(&scratch.m_in[i * 42 + 32..i * 42 + 42]); }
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

fn pool_rank_and_summary(
    avx: bool,
    n: usize,
    slot_ranges: &[(usize, usize)],
    xc_sel_pad: &[f32],
    sr: &[f32],
    h_cur: &[f32],
    g_in: Option<&[f32]>,
    p_rank: &mut [f32],
    gate_in: &mut [f32],
) {
    let (k_l1p, k_iln) = k_log_lut();
    for i in 0..n {
        let (cs, ce) = slot_ranges[i];
        let k = ce - cs;
        let gi = &mut gate_in[i * 128..(i + 1) * 128];
        let (hw, sr_out) = {
            let (_, rest) = gi.split_at_mut(48);
            let (h_s, s_rest) = rest.split_at_mut(48);
            (h_s, &mut s_rest[..20])
        };
        if k == 1 {
            p_rank[cs] = 1.0;
            hw.copy_from_slice(&h_cur[cs * D_MODEL..(cs + 1) * D_MODEL]);
            sr_out[0] = k_l1p[1];
            sr_out[1] = 1.0; sr_out[2] = 1.0; sr_out[3] = 1.0; sr_out[4] = 0.0;
            sr_out[5..18].copy_from_slice(&xc_sel_pad[cs * 16..cs * 16 + 13]);
            if let Some(gp) = g_in {
                let gr = &gp[cs * 10..cs * 10 + 10];
                sr_out[18] = (gr[6] + gr[7]).clamp(0.0, 4.0) * 0.25;
                sr_out[19] = (gr[1] + gr[8]).clamp(0.0, 4.0) * 0.25;
            } else {
                sr_out[18] = 0.0; sr_out[19] = 0.0;
            }
            continue;
        }

        let (p_top1, margin, ent) = if k == 2 {
            let diff = sr[cs] - sr[cs + 1];
            let ad = diff.abs();
            let denom = 1.0 + (-ad).exp();
            let p_hi = denom.recip();
            let p_lo = 1.0 - p_hi;
            if diff >= 0.0 { p_rank[cs] = p_hi; p_rank[cs + 1] = p_lo; }
            else { p_rank[cs] = p_lo; p_rank[cs + 1] = p_hi; }
            let ent2 = if p_lo >= 1e-7 { denom.ln() + p_lo * ad }
                else { -(p_hi.max(1e-7).ln() * p_hi + p_lo.max(1e-7).ln() * p_lo) };
            (p_hi, p_hi - p_lo, ent2.max(0.0))
        } else {
            let mut mx = f32::NEG_INFINITY;
            for c in cs..ce { let v = sr[c]; p_rank[c] = v; if v > mx { mx = v; } }
            let denom = run_softmax_inplace(avx, &mut p_rank[cs..ce], mx);
            let (mut top1, mut top2, mut exp_shifted) = (0.0f32, 0.0f32, 0.0f32);
            for c in cs..ce {
                let p = p_rank[c];
                if p >= top1 { top2 = top1; top1 = p; } else if p > top2 { top2 = p; }
                exp_shifted += p * (sr[c] - mx);
            }
            (top1, top1 - top2, (denom.ln() - exp_shifted).max(0.0))
        };

        let mut w_xc = [0.0f32; 16];
        run_weighted_pool48_xc16(avx, h_cur, xc_sel_pad, p_rank, cs, ce, hw, &mut w_xc);

        let mut w_gc = [0.0f32; 2];
        if let Some(gp) = g_in {
            for c in cs..ce {
                let p = p_rank[c];
                let gr = &gp[c * 10..c * 10 + 10];
                w_gc[0] += p * (gr[6] + gr[7]);
                w_gc[1] += p * (gr[1] + gr[8]);
            }
        }
        let (l1p, iln) = if k <= 16 { (k_l1p[k], k_iln[k]) } else { let kf = k as f32; (kf.ln_1p() / 3.0, (kf + 1.0).ln().recip()) };
        sr_out[0] = l1p;
        sr_out[1] = 0.0;
        sr_out[2] = p_top1;
        sr_out[3] = margin;
        sr_out[4] = ent * iln;
        sr_out[5..18].copy_from_slice(&w_xc[..13]);
        sr_out[18] = w_gc[0].clamp(0.0, 4.0) * 0.25;
        sr_out[19] = w_gc[1].clamp(0.0, 4.0) * 0.25;
    }
}

#[inline]
fn softmax_inplace_scalar(buf: &mut [f32], mx: f32) -> f32 {
    let mut denom = 0.0f32;
    for v in buf.iter_mut() { let e = (*v - mx).exp(); *v = e; denom += e; }
    let inv = denom.recip();
    for v in buf.iter_mut() { *v *= inv; }
    denom
}

#[inline]
fn weighted_pool48_xc16_scalar(
    h_cur: &[f32],
    xc_sel_pad: &[f32],
    p_rank: &[f32],
    cs: usize,
    ce: usize,
    hw: &mut [f32],
    w_xc: &mut [f32; 16],
) {
    hw.fill(0.0);
    for c in cs..ce {
        let p = p_rank[c];
        let hc = &h_cur[c * D_MODEL..(c + 1) * D_MODEL];
        for d in 0..D_MODEL { hw[d] += p * hc[d]; }
        let xs = &xc_sel_pad[c * 16..c * 16 + 13];
        for u in 0..13 { w_xc[u] += p * xs[u]; }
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
    if n == 0 || m == 0 {
        for s in &doc.slots {
            scratch.preds.push(SlotPrediction { slot_id: s.slot_id, best_cand: None, p_best: 0.0, margin: 0.0, z_gate: 0.0 });
        }
        return &scratch.preds;
    }

    let avx = use_avx2(mode);

    scratch.m_in.resize(n * 42, 0.0);
    scratch.hm.resize(n * D_MODEL, 0.0);
    scratch.hm_tmp.resize(n * D_MODEL, 0.0);
    scratch.xc_sel_pad.resize(m * 16, 0.0);
    scratch.h1.resize(m * D_MODEL, 0.0);
    scratch.h_cur.resize(m * D_MODEL, 0.0);
    scratch.g_in.resize(m * 10, 0.0);
    scratch.s1.resize(m, 0.0);
    scratch.sr.resize(m, 0.0);
    scratch.p_rank.resize(m, 0.0);
    scratch.p_joint.resize(m, 0.0);
    scratch.p_g.resize(n, 0.0);
    scratch.z_g.resize(n, 0.0);
    scratch.gate_in.resize(n * 128, 0.0);

    // 1+2. Pack slot embeddings + xm & run m_enc (`id_e` lives in `m_in[32..42]`!)
    tick!(m_enc, {
        for i in 0..n {
            let s = &doc.slots[scratch.order[i] as usize];
            let ke = &weights.kind_emb[(s.kind as usize).min(2)];
            let fe = &weights.form_emb[(s.form_bucket as usize).min(8)];
            let mi = &mut scratch.m_in[i * 42..(i + 1) * 42];
            mi[0..RESIDUAL_M_FEATS].copy_from_slice(&s.feats);
            mi[RESIDUAL_M_FEATS..RESIDUAL_M_FEATS + 4].copy_from_slice(ke);
            mi[RESIDUAL_M_FEATS + 4..42].copy_from_slice(fe);
        }
        run_linear_out48_bias(avx, &scratch.m_in, n, &weights.m_enc_0, &mut scratch.hm_tmp);
        run_layernorm(avx, &scratch.hm_tmp, n, &weights.m_enc_ln0, &mut scratch.hm, true);
        run_linear_out48_bias(avx, &scratch.hm, n, &weights.m_enc_1, &mut scratch.hm_tmp);
        run_layernorm(avx, &scratch.hm_tmp, n, &weights.m_enc_ln1, &mut scratch.hm, true);
    });

    // 3. Fused zero-skip c_enc (`W_hm @ hm + bias` once per slot + sparse `W_xc @ xc` + LN + SiLU straight to `h1`!)
    //    Also packs contiguous `xc_sel_pad [M, 16]` once for all 3 pooling steps.
    tick!(c_enc, {
        run_linear_out48_bias(avx, &scratch.hm, n, &weights.c_enc_hm, &mut scratch.hm_tmp);
        run_c_enc_sparse(avx, doc, &scratch.order, &scratch.slot_ranges, &scratch.hm_tmp, weights, &mut scratch.h1, &mut scratch.xc_sel_pad);
    });

    // 4. block1 (k=1 uses W_ov bypass, k>=2 uses L1/L2-resident slot-group chunking + fused FFN + rank_head1)
    run_set_attn_block::<PROFILED>(
        avx, &weights.block1, &mut scratch.h1, m, scratch.m1_end, &scratch.slot_ranges,
        Some((&weights.rank_head1, None, &mut scratch.s1)),
        prof.as_deref_mut().map(|p| (&mut p.b1_gemm, &mut p.b1_attn)),
    );

    // 5. initial pool + gate_pre (writes h_win & summ directly into gate_in!)
    tick!(pool_init, {
        pool_rank_and_summary(
            avx, n, &scratch.slot_ranges, &scratch.xc_sel_pad,
            &scratch.s1, &scratch.h1, None, &mut scratch.p_rank, &mut scratch.gate_in,
        );
        for i in 0..n {
            let gi = &mut scratch.gate_in[i * 128..(i + 1) * 128];
            gi[0..48].copy_from_slice(&scratch.hm[i * 48..(i + 1) * 48]);
            gi[116..126].copy_from_slice(&scratch.m_in[i * 42 + 32..i * 42 + 42]);
            gi[126] = 0.0; gi[127] = 0.0;
        }
        run_f32_head(avx, &scratch.gate_in, n, &weights.gate_pre, &mut scratch.z_g, false);
        for i in 0..n {
            let s = &doc.slots[scratch.order[i] as usize];
            scratch.p_g[i] = if s.kind == SlotKind::P1Verify { 1.0 } else { sigmoid(scratch.z_g[i]) };
        }
    });

    tick!(graph_loo, { precompute_graph_indices(doc, m, scratch); });

    // 6. 2-hop document-graph refinement (`rank_head2` fused into `block2` FFN epilogue!)
    for hop in 0..HOPS {
        tick!(graph_loo, { build_graph_cand_feats(avx, doc, m, scratch); });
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
                &scratch.sr, &scratch.h_cur, Some(&scratch.g_in), &mut scratch.p_rank, &mut scratch.gate_in,
            );
            compute_1d_loo_means(n, hop == 0, scratch);
            run_gate_mlp_fused(avx, &scratch.gate_in, n, &weights.gate_mlp_0, &weights.gate_mlp_ln, &weights.gate_mlp_out, &mut scratch.z_g);
            for i in 0..n {
                let s = &doc.slots[scratch.order[i] as usize];
                scratch.p_g[i] = if s.kind == SlotKind::P1Verify { 1.0 } else { sigmoid(scratch.z_g[i]) };
            }
        });
    }

    // 7. Calibrated per-slot predictions written back in original slot order!
    scratch.preds.resize(n_orig, SlotPrediction { slot_id: 0, best_cand: None, p_best: 0.0, margin: 0.0, z_gate: 0.0 });
    if n < n_orig {
        for (oi, s) in doc.slots.iter().enumerate() {
            if s.cands.is_empty() {
                scratch.preds[oi] = SlotPrediction { slot_id: s.slot_id, best_cand: None, p_best: 0.0, margin: 0.0, z_gate: 0.0 };
            }
        }
    }
    for i in 0..n {
        let oi = scratch.order[i] as usize;
        let s = &doc.slots[oi];
        let (cs, ce) = scratch.slot_ranges[i];
        let k = ce - cs;
        let knd = (s.kind as usize).min(2);
        let fb = (s.form_bucket as usize).min(8);
        let inv_t = weights.temp_k[knd].recip();
        let (best_j, p1, margin) = if k == 1 {
            (0u16, 1.0f32, 1.0f32)
        } else if k == 2 {
            let p0 = sigmoid((scratch.sr[cs] - scratch.sr[cs + 1]) * inv_t);
            let p1v = 1.0 - p0;
            if p0 >= p1v { (0u16, p0, p0 - p1v) } else { (1u16, p1v, p1v - p0) }
        } else {
            let mut mx = f32::NEG_INFINITY;
            for c in cs..ce {
                let v = scratch.sr[c] * inv_t;
                scratch.p_rank[c] = v;
                if v > mx { mx = v; }
            }
            let _ = run_softmax_inplace(avx, &mut scratch.p_rank[cs..ce], mx);

            let (mut top1, mut top2, mut best_idx) = (-1.0f32, 0.0f32, 0usize);
            for j in 0..k {
                let p = scratch.p_rank[cs + j];
                if p > top1 { top2 = top1.max(0.0); top1 = p; best_idx = j; } else if p > top2 { top2 = p; }
            }
            (best_idx as u16, top1, top1 - top2)
        };
        let p_best = if knd == 2 { p1 } else {
            let [a, b] = weights.gate_kf[knd][fb];
            sigmoid(a * scratch.z_g[i] + b) * p1
        };
        scratch.preds[oi] = SlotPrediction { slot_id: s.slot_id, best_cand: Some(best_j), p_best, margin, z_gate: scratch.z_g[i] };
    }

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
            let mut m = CiteMeta::default();
            m.authority = cand.authority;
            m.form = Form::Reference;
            scratch.meta.push(m);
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

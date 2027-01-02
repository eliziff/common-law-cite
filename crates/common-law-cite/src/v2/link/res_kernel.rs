//! Pure-Rust AVX2+FMA INT8 inference kernel for residual citation resolution (`CRG1`).
//!
//! Zero external runtime dependencies: loads compact per-row symmetric INT8 weights (~61 KiB),
//! unpacks into L1-resident `N`-blocked `[out/16][in][16]` panels once at load time, dispatches
//! to 6x16 register-blocked AVX2+FMA kernels with L1 chunk-tiled SetAttention+FFN blocks,
//! transposed-`K` in-register AVX2 softmax, Estrin parallel `exp`, algebraic `c_enc` splitting,
//! multiplicity-pruned flat dense document-graph LOO indexing, and exact softmax-identity entropy.

use crate::fx::FxMap;
use crate::model::Form;
use crate::v2::ir::{CiteId, CiteKind, ParsedCite, RefCite};
use crate::v2::lex::SimdMode;
use crate::v2::link::cluster::CiteMeta;
use crate::v2::link::residual::{
    ResidualDoc, ResidualSlot, ResidualTarget, SlotKind, RESIDUAL_C_FEATS, RESIDUAL_M_FEATS,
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
const M_BLK: usize = 144;
const BLOCK_TILE_ROWS: usize = 96; // 16 * 6 rows: fits L2 across 8 Rayon threads with minimal tail overhead

#[inline(always)]
const fn pad8(n: usize) -> usize {
    (n + 7) & !7
}

#[inline(always)]
fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

#[inline(always)]
fn silu_scalar(x: f32) -> f32 {
    x / (1.0 + (-x).exp())
}

#[inline(always)]
fn fast_ln1p(v: f32) -> f32 {
    if v > 0.0 {
        v.ln_1p()
    } else {
        0.0
    }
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
// Weight Structures & CRG1 Binary Loader (Packs to L1-Resident [O/16][K][16])
// ---------------------------------------------------------------------------

struct PackedLinear {
    out_dim: usize,
    in_dim: usize,
    w_packed: Vec<f32>,
    bias: Option<Vec<f32>>,
}

impl PackedLinear {
    fn from_rowwise_i8(
        out_dim: usize,
        in_dim: usize,
        in_pad_src: usize,
        col_offset: usize,
        w_q: &[i8],
        scales: &[f32],
        bias: Option<Vec<f32>>,
    ) -> Self {
        debug_assert!(out_dim % 8 == 0);
        let mut w_packed = Vec::with_capacity(out_dim * in_dim);
        let n16 = out_dim / 16;
        for p in 0..n16 {
            let o0 = p * 16;
            for k in 0..in_dim {
                for j in 0..16 {
                    let o = o0 + j;
                    let q = w_q[o * in_pad_src + col_offset + k];
                    w_packed.push(f32::from(q) * scales[o]);
                }
            }
        }
        if out_dim % 16 == 8 {
            let o0 = n16 * 16;
            for k in 0..in_dim {
                for j in 0..8 {
                    let o = o0 + j;
                    let q = w_q[o * in_pad_src + col_offset + k];
                    w_packed.push(f32::from(q) * scales[o]);
                }
            }
        }
        Self { out_dim, in_dim, w_packed, bias }
    }
}

struct LayerNorm {
    dim: usize,
    weight: Vec<f32>,
    bias: Vec<f32>,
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
    ln2: LayerNorm,
    ff1: PackedLinear,
    ff2: PackedLinear,
}

/// Loaded `CRG1` quantized graph-resolution weights (~61 KiB on disk, ~220 KiB L1/L2 packed).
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
    c_enc_xc: PackedLinear,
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
        let mut out = Vec::with_capacity(n);
        for ch in raw.chunks_exact(4) {
            out.push(f32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]));
        }
        Ok(out)
    }

    fn i8_vec(&mut self, n: usize) -> Result<Vec<i8>, &'static str> {
        let raw = self.take(n)?;
        Ok(raw.iter().map(|&b| b as i8).collect())
    }

    fn packed_linear(
        &mut self,
        out_dim: usize,
        in_dim: usize,
        has_bias: bool,
    ) -> Result<PackedLinear, &'static str> {
        let in_pad = pad8(in_dim);
        let w_q = self.i8_vec(out_dim * in_pad)?;
        let scales = self.f32_vec(out_dim)?;
        let bias = if has_bias { Some(self.f32_vec(out_dim)?) } else { None };
        Ok(PackedLinear::from_rowwise_i8(out_dim, in_dim, in_pad, 0, &w_q, &scales, bias))
    }

    fn split_c_enc_linear(&mut self) -> Result<(PackedLinear, PackedLinear), &'static str> {
        let out_dim = D_MODEL;
        let in_total = RESIDUAL_C_FEATS + D_MODEL;
        let in_pad = pad8(in_total);
        let w_q = self.i8_vec(out_dim * in_pad)?;
        let scales = self.f32_vec(out_dim)?;
        let bias = self.f32_vec(out_dim)?;
        let xc = PackedLinear::from_rowwise_i8(out_dim, RESIDUAL_C_FEATS, in_pad, 0, &w_q, &scales, None);
        let hm = PackedLinear::from_rowwise_i8(out_dim, D_MODEL, in_pad, RESIDUAL_C_FEATS, &w_q, &scales, Some(bias));
        Ok((xc, hm))
    }

    fn layernorm(&mut self, dim: usize) -> Result<LayerNorm, &'static str> {
        let weight = self.f32_vec(dim)?;
        let bias = self.f32_vec(dim)?;
        Ok(LayerNorm { dim, weight, bias })
    }

    fn f32_head(&mut self, in_dim: usize) -> Result<F32Head, &'static str> {
        let in_pad = pad8(in_dim);
        let weight = self.f32_vec(in_pad)?;
        let bias = self.f32_le()?;
        Ok(F32Head { in_pad, weight, bias })
    }

    fn set_attn(&mut self) -> Result<SetAttnWeights, &'static str> {
        let ln1 = self.layernorm(D_MODEL)?;
        let qkv = self.packed_linear(3 * D_MODEL, D_MODEL, false)?;
        let proj = self.packed_linear(D_MODEL, D_MODEL, false)?;
        let ln2 = self.layernorm(D_MODEL)?;
        let ff1 = self.packed_linear(2 * D_MODEL, D_MODEL, true)?;
        let ff2 = self.packed_linear(D_MODEL, 2 * D_MODEL, true)?;
        Ok(SetAttnWeights { ln1, qkv, proj, ln2, ff1, ff2 })
    }
}

impl CiteResWeights {
    /// Parse a `CRG1` binary weight blob and pack weights for cache-optimal SIMD execution.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, &'static str> {
        let mut r = Reader { buf: bytes, pos: 0 };
        if r.take(4)? != MAGIC {
            return Err("invalid CRG1 magic");
        }
        let ver = r.u16_le()?;
        let d = r.u16_le()? as usize;
        let nh = r.u16_le()? as usize;
        let hops = r.u16_le()? as usize;
        let fm = r.u16_le()? as usize;
        let fc = r.u16_le()? as usize;
        let gh = r.u16_le()? as usize;
        if ver != VERSION
            || d != D_MODEL
            || nh != N_HEADS
            || hops != HOPS
            || fm != RESIDUAL_M_FEATS
            || fc != RESIDUAL_C_FEATS
            || gh != GATE_HIDDEN
        {
            return Err("unsupported CRG1 header dimensions");
        }
        let mut xc_sel_cols = [0usize; XC_SEL_LEN];
        let raw_cols = r.take(XC_SEL_LEN)?;
        for (i, &c) in raw_cols.iter().enumerate() {
            if (c as usize) >= RESIDUAL_C_FEATS {
                return Err("CRG1 xc_sel column out of range");
            }
            xc_sel_cols[i] = c as usize;
        }
        let _reserved = r.take(1)?;

        let mut temp_k = [1.0f32; 3];
        for t in &mut temp_k {
            *t = r.f32_le()?;
        }
        let mut gate_kf = [[[1.0f32, 0.0f32]; 9]; 2];
        for k in 0..2 {
            for fb in 0..9 {
                gate_kf[k][fb][0] = r.f32_le()?;
                gate_kf[k][fb][1] = r.f32_le()?;
            }
        }

        let mut kind_emb = [[0.0f32; 4]; 3];
        for row in &mut kind_emb {
            for v in row.iter_mut() {
                *v = r.f32_le()?;
            }
        }
        let mut form_emb = [[0.0f32; 6]; 9];
        for row in &mut form_emb {
            for v in row.iter_mut() {
                *v = r.f32_le()?;
            }
        }

        let m_enc_0 = r.packed_linear(D_MODEL, RESIDUAL_M_FEATS + 10, true)?;
        let m_enc_ln0 = r.layernorm(D_MODEL)?;
        let m_enc_1 = r.packed_linear(D_MODEL, D_MODEL, true)?;
        let m_enc_ln1 = r.layernorm(D_MODEL)?;
        let (c_enc_xc, c_enc_hm) = r.split_c_enc_linear()?;
        let c_enc_ln0 = r.layernorm(D_MODEL)?;
        let block1 = r.set_attn()?;
        let rank_head1 = r.f32_head(D_MODEL)?;
        let g_proj_0 = r.packed_linear(D_MODEL, 10, true)?;
        let g_proj_ln = r.layernorm(D_MODEL)?;
        let block2 = r.set_attn()?;
        let rank_head2 = r.f32_head(D_MODEL)?;
        let gate_pre = r.f32_head(D_MODEL + D_MODEL + 20 + 10)?;
        let gate_mlp_0 = r.packed_linear(GATE_HIDDEN, D_MODEL + D_MODEL + 20 + 2 + 10, true)?;
        let gate_mlp_ln = r.layernorm(GATE_HIDDEN)?;
        let gate_mlp_out = r.f32_head(GATE_HIDDEN)?;

        if r.pos != bytes.len() {
            return Err("CRG1 trailing bytes after payload");
        }

        Ok(Self {
            xc_sel_cols,
            temp_k,
            gate_kf,
            kind_emb,
            form_emb,
            m_enc_0,
            m_enc_ln0,
            m_enc_1,
            m_enc_ln1,
            c_enc_xc,
            c_enc_hm,
            c_enc_ln0,
            block1,
            rank_head1,
            g_proj_0,
            g_proj_ln,
            block2,
            rank_head2,
            gate_pre,
            gate_mlp_0,
            gate_mlp_ln,
            gate_mlp_out,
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
    slot_ranges: Vec<(usize, usize)>,
    chunk_ranges: Vec<(usize, usize)>,
    id_e: Vec<f32>,
    m_in: Vec<f32>,
    hm: Vec<f32>,
    hm_tmp: Vec<f32>,
    xc_tile: Vec<f32>,
    ln_tmp: Vec<f32>,
    qkv: Vec<f32>,
    attn_out: Vec<f32>,
    ff_mid: Vec<f32>,
    h1: Vec<f32>,
    h_cur: Vec<f32>,
    g_in: Vec<f32>,
    s1: Vec<f32>,
    sr: Vec<f32>,
    p_rank: Vec<f32>,
    p_joint: Vec<f32>,
    p_g: Vec<f32>,
    z_g: Vec<f32>,
    h_win: Vec<f32>,
    summ: Vec<f32>,
    gate_in: Vec<f32>,
    gate_h: Vec<f32>,
    gate_ln_out: Vec<f32>,
    g_term_loo: Vec<f32>,
    g_para_loo: Vec<f32>,
    // Precomputed flat dense document-graph indices
    g_idx: Vec<[u32; 8]>,
    g_n_pairs: [usize; 6],
    para_dense: Vec<u32>,
    term_dense: Vec<u32>,
    n_paras_dense: usize,
    n_terms_dense: usize,
    // Fast flat multiplicity counters for dense IDs + small maps for optional IDs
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
    // Flat L1-resident accumulation buffers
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

fn linear_scalar(
    x: &[f32],
    rows: usize,
    w: &PackedLinear,
    y: &mut [f32],
    accumulate: bool,
    apply_silu: bool,
) {
    let k_dim = w.in_dim;
    let out_dim = w.out_dim;
    let n16 = out_dim / 16;
    let has_tail8 = (out_dim & 8) != 0;
    let bias = w.bias.as_deref();

    for t in 0..rows {
        let xr = &x[t * k_dim..(t + 1) * k_dim];
        let yr = &mut y[t * out_dim..(t + 1) * out_dim];

        for p in 0..n16 {
            let o0 = p * 16;
            let mut acc = [0.0f32; 16];
            if accumulate {
                acc.copy_from_slice(&yr[o0..o0 + 16]);
            }
            if let Some(b) = bias {
                for j in 0..16 {
                    acc[j] += b[o0 + j];
                }
            }
            let panel = &w.w_packed[p * k_dim * 16..(p + 1) * k_dim * 16];
            for k in 0..k_dim {
                let xv = xr[k];
                let wp = &panel[k * 16..(k + 1) * 16];
                for j in 0..16 {
                    acc[j] += xv * wp[j];
                }
            }
            if apply_silu {
                for v in &mut acc {
                    *v = silu_scalar(*v);
                }
            }
            yr[o0..o0 + 16].copy_from_slice(&acc);
        }

        if has_tail8 {
            let o0 = n16 * 16;
            let mut acc = [0.0f32; 8];
            if accumulate {
                acc.copy_from_slice(&yr[o0..o0 + 8]);
            }
            if let Some(b) = bias {
                for j in 0..8 {
                    acc[j] += b[o0 + j];
                }
            }
            let panel = &w.w_packed[n16 * k_dim * 16..];
            for k in 0..k_dim {
                let xv = xr[k];
                let wp = &panel[k * 8..(k + 1) * 8];
                for j in 0..8 {
                    acc[j] += xv * wp[j];
                }
            }
            if apply_silu {
                for v in &mut acc {
                    *v = silu_scalar(*v);
                }
            }
            yr[o0..o0 + 8].copy_from_slice(&acc);
        }
    }
}

fn layernorm_scalar(
    x: &[f32],
    rows: usize,
    ln: &LayerNorm,
    y: &mut [f32],
    apply_silu: bool,
    add_res: Option<&[f32]>,
) {
    let dim = ln.dim;
    let inv_d = 1.0 / (dim as f32);
    for t in 0..rows {
        let off = t * dim;
        let xr = &x[off..off + dim];
        let yr = &mut y[off..off + dim];
        let mut sum = 0.0f32;
        for &v in xr {
            sum += v;
        }
        let mean = sum * inv_d;
        let mut var = 0.0f32;
        for &v in xr {
            let d = v - mean;
            var += d * d;
        }
        let inv_std = 1.0 / (var * inv_d + LN_EPS).sqrt();
        if let Some(res) = add_res {
            let rr = &res[off..off + dim];
            for i in 0..dim {
                let mut v = (xr[i] - mean) * inv_std * ln.weight[i] + ln.bias[i];
                if apply_silu {
                    v = silu_scalar(v);
                }
                yr[i] = v + rr[i];
            }
        } else {
            for i in 0..dim {
                let v = (xr[i] - mean) * inv_std * ln.weight[i] + ln.bias[i];
                yr[i] = if apply_silu { silu_scalar(v) } else { v };
            }
        }
    }
}

fn f32_head_scalar(x: &[f32], rows: usize, head: &F32Head, y: &mut [f32], accumulate: bool) {
    let kp = head.in_pad;
    let w = &head.weight;
    let b = head.bias;
    for t in 0..rows {
        let xr = &x[t * kp..(t + 1) * kp];
        let mut acc = 0.0f32;
        for k in 0..kp {
            acc += xr[k] * w[k];
        }
        let v = acc + b;
        if accumulate {
            y[t] += v;
        } else {
            y[t] = v;
        }
    }
}

fn set_attention_scalar(qkv: &[f32], slot_ranges: &[(usize, usize)], out: &mut [f32]) {
    let scale = (D_HEAD as f32).sqrt().recip();
    let mut scores_stack = [0.0f32; 32];
    let mut scores_heap = Vec::new();
    for &(cs, ce) in slot_ranges {
        let k = ce - cs;
        if k == 0 {
            continue;
        }
        if k == 1 {
            let src = &qkv[cs * 144 + 96..cs * 144 + 144];
            out[cs * D_MODEL..(cs + 1) * D_MODEL].copy_from_slice(src);
            continue;
        }
        let scores: &mut [f32] = if k <= scores_stack.len() {
            &mut scores_stack[..k]
        } else {
            scores_heap.resize(k, 0.0);
            &mut scores_heap[..k]
        };
        for h in 0..N_HEADS {
            let q_off = h * D_HEAD;
            let k_off = D_MODEL + h * D_HEAD;
            let v_off = 2 * D_MODEL + h * D_HEAD;
            for a in 0..k {
                let qa = &qkv[(cs + a) * 144 + q_off..(cs + a) * 144 + q_off + D_HEAD];
                let mut mx = f32::NEG_INFINITY;
                for b in 0..k {
                    let kb = &qkv[(cs + b) * 144 + k_off..(cs + b) * 144 + k_off + D_HEAD];
                    let mut dot = 0.0f32;
                    for d in 0..D_HEAD {
                        dot += qa[d] * kb[d];
                    }
                    let sc = dot * scale;
                    scores[b] = sc;
                    if sc > mx {
                        mx = sc;
                    }
                }
                let mut denom = 0.0f32;
                for s in scores.iter_mut() {
                    let e = (*s - mx).exp();
                    *s = e;
                    denom += e;
                }
                let inv_den = 1.0 / denom;
                let dst = &mut out[(cs + a) * D_MODEL + q_off..(cs + a) * D_MODEL + q_off + D_HEAD];
                dst.fill(0.0);
                for b in 0..k {
                    let w = scores[b] * inv_den;
                    let vb = &qkv[(cs + b) * 144 + v_off..(cs + b) * 144 + v_off + D_HEAD];
                    for d in 0..D_HEAD {
                        dst[d] += w * vb[d];
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// High-Throughput AVX2 + FMA Kernels (6x16 Packed GEMM, Estrin Exp, Transposed-K Attn)
// ---------------------------------------------------------------------------

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
mod avx2 {
    #[cfg(target_arch = "x86")]
    use std::arch::x86::*;
    #[cfg(target_arch = "x86_64")]
    use std::arch::x86_64::*;

    use super::{F32Head, LayerNorm, PackedLinear, D_HEAD, D_MODEL, LN_EPS, M_BLK, N_HEADS};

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

    /// Accurate 8-lane `exp(x)` via Cody-Waite range reduction + Estrin parallel degree-7 polynomial.
    /// 3-level parallel FMA tree (vs 7-deep serial Horner chain), < 2e-6 relative error.
    #[inline]
    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn exp_ps_avx2(x: __m256) -> __m256 {
        let lo = _mm256_set1_ps(-87.336544_f32);
        let hi = _mm256_set1_ps(88.376262_f32);
        let xc = _mm256_min_ps(_mm256_max_ps(x, lo), hi);

        let log2e = _mm256_set1_ps(1.4426950408889634_f32);
        let ln2_hi = _mm256_set1_ps(0.693359375_f32);
        let ln2_lo = _mm256_set1_ps(-2.12194440e-4_f32);

        let fx = _mm256_round_ps(
            _mm256_mul_ps(xc, log2e),
            _MM_FROUND_TO_NEAREST_INT | _MM_FROUND_NO_EXC,
        );
        let r = _mm256_fnmadd_ps(fx, ln2_hi, xc);
        let r = _mm256_fnmadd_ps(fx, ln2_lo, r);
        let r2 = _mm256_mul_ps(r, r);
        let r4 = _mm256_mul_ps(r2, r2);

        let one = _mm256_set1_ps(1.0_f32);
        let p01 = _mm256_add_ps(one, r);
        let p23 = _mm256_fmadd_ps(_mm256_set1_ps(1.6666665459e-1_f32), r, _mm256_set1_ps(5.0000001201e-1_f32));
        let p45 = _mm256_fmadd_ps(_mm256_set1_ps(8.3334519073e-3_f32), r, _mm256_set1_ps(4.1665795894e-2_f32));
        let p67 = _mm256_fmadd_ps(_mm256_set1_ps(1.9875691500e-4_f32), r, _mm256_set1_ps(1.3981999507e-3_f32));

        let p03 = _mm256_fmadd_ps(p23, r2, p01);
        let p47 = _mm256_fmadd_ps(p67, r2, p45);
        let p = _mm256_fmadd_ps(p47, r4, p03);

        let n_i32 = _mm256_cvtps_epi32(fx);
        let pow2 = _mm256_castsi256_ps(_mm256_slli_epi32(
            _mm256_add_epi32(n_i32, _mm256_set1_epi32(127)),
            23,
        ));
        _mm256_mul_ps(p, pow2)
    }

    #[inline]
    #[target_feature(enable = "avx2,fma")]
    unsafe fn rsqrt_nr_bcast_avx2(x: f32) -> __m256 {
        let vx = _mm_set_ss(x);
        let r = _mm_rsqrt_ss(vx);
        let half = _mm_set_ss(0.5);
        let three_halves = _mm_set_ss(1.5);
        let r2 = _mm_mul_ss(r, r);
        let nr = _mm_mul_ss(r, _mm_fnmadd_ss(_mm_mul_ss(half, vx), r2, three_halves));
        _mm256_set1_ps(_mm_cvtss_f32(nr))
    }

    #[inline]
    #[target_feature(enable = "avx2,fma")]
    unsafe fn rcp_nr_avx2(d: __m256) -> __m256 {
        let two = _mm256_set1_ps(2.0);
        let r = _mm256_rcp_ps(d);
        _mm256_mul_ps(r, _mm256_fnmadd_ps(d, r, two))
    }

    /// 23-bit accurate `SiLU(v) = v / (1 + exp(-v))` via `rcp` + 1 Newton-Raphson step.
    #[inline]
    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn silu_ps_avx2(v: __m256) -> __m256 {
        let one = _mm256_set1_ps(1.0);
        let neg_v = _mm256_xor_ps(v, _mm256_set1_ps(-0.0));
        let denom = _mm256_add_ps(one, exp_ps_avx2(neg_v));
        _mm256_mul_ps(v, rcp_nr_avx2(denom))
    }

    #[inline]
    #[target_feature(enable = "avx2")]
    unsafe fn hsum_ps_avx2(v: __m256) -> f32 {
        let lo = _mm256_castps256_ps128(v);
        let hi = _mm256_extractf128_ps(v, 1);
        let s4 = _mm_add_ps(lo, hi);
        let shuf = _mm_movehdup_ps(s4);
        let s2 = _mm_add_ps(s4, shuf);
        let shuf2 = _mm_movehl_ps(shuf, s2);
        _mm_cvtss_f32(_mm_add_ss(s2, shuf2))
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
        let s01 = _mm256_hadd_ps(v0, v1);
        let s23 = _mm256_hadd_ps(v2, v3);
        let s0123 = _mm256_hadd_ps(s01, s23);
        let lo = _mm256_castps256_ps128(s0123);
        let hi = _mm256_extractf128_ps(s0123, 1);
        _mm_add_ps(lo, hi)
    }

    /// L1-blocked (`M_BLK=144`) panel-outer 6x16 register-blocked packed AVX2+FMA GEMM.
    /// Keeps each 16-col weight panel (3 KiB) + `x_blk` (27 KiB) pinned in L1D across 24 tiles,
    /// with zero YMM register spills and optional fused residual accumulate + SiLU.
    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn linear_avx2(
        x: &[f32],
        rows: usize,
        w: &PackedLinear,
        y: &mut [f32],
        accumulate: bool,
        apply_silu: bool,
    ) {
        let k_dim = w.in_dim;
        let out_dim = w.out_dim;
        let n16 = out_dim / 16;
        let has_tail8 = (out_dim & 8) != 0;
        let w_base = w.w_packed.as_ptr();
        let b_ptr = w.bias.as_deref().map(<[f32]>::as_ptr);
        let x_ptr = x.as_ptr();
        let y_ptr = y.as_mut_ptr();

        let full6_end = (rows / 6) * 6;
        let mut t_blk = 0usize;
        while t_blk < full6_end {
            let blk_end = (t_blk + M_BLK).min(full6_end);
            for p in 0..n16 {
                let o = p * 16;
                let panel_base = w_base.add(p * k_dim * 16);
                let (b0, b1) = match b_ptr {
                    Some(bp) => (_mm256_loadu_ps(bp.add(o)), _mm256_loadu_ps(bp.add(o + 8))),
                    None => (_mm256_setzero_ps(), _mm256_setzero_ps()),
                };
                let mut t = t_blk;
                while t < blk_end {
                    let x0 = x_ptr.add(t * k_dim);
                    let x1 = x0.add(k_dim);
                    let x2 = x1.add(k_dim);
                    let x3 = x2.add(k_dim);
                    let x4 = x3.add(k_dim);
                    let x5 = x4.add(k_dim);

                    let y0 = y_ptr.add(t * out_dim);
                    let y1 = y0.add(out_dim);
                    let y2 = y1.add(out_dim);
                    let y3 = y2.add(out_dim);
                    let y4 = y3.add(out_dim);
                    let y5 = y4.add(out_dim);

                    let (mut c00, mut c01, mut c10, mut c11, mut c20, mut c21, mut c30, mut c31, mut c40, mut c41, mut c50, mut c51) =
                        if accumulate {
                            let (mut a00, mut a01) = (_mm256_loadu_ps(y0.add(o)), _mm256_loadu_ps(y0.add(o + 8)));
                            let (mut a10, mut a11) = (_mm256_loadu_ps(y1.add(o)), _mm256_loadu_ps(y1.add(o + 8)));
                            let (mut a20, mut a21) = (_mm256_loadu_ps(y2.add(o)), _mm256_loadu_ps(y2.add(o + 8)));
                            let (mut a30, mut a31) = (_mm256_loadu_ps(y3.add(o)), _mm256_loadu_ps(y3.add(o + 8)));
                            let (mut a40, mut a41) = (_mm256_loadu_ps(y4.add(o)), _mm256_loadu_ps(y4.add(o + 8)));
                            let (mut a50, mut a51) = (_mm256_loadu_ps(y5.add(o)), _mm256_loadu_ps(y5.add(o + 8)));
                            if b_ptr.is_some() {
                                a00 = _mm256_add_ps(a00, b0); a01 = _mm256_add_ps(a01, b1);
                                a10 = _mm256_add_ps(a10, b0); a11 = _mm256_add_ps(a11, b1);
                                a20 = _mm256_add_ps(a20, b0); a21 = _mm256_add_ps(a21, b1);
                                a30 = _mm256_add_ps(a30, b0); a31 = _mm256_add_ps(a31, b1);
                                a40 = _mm256_add_ps(a40, b0); a41 = _mm256_add_ps(a41, b1);
                                a50 = _mm256_add_ps(a50, b0); a51 = _mm256_add_ps(a51, b1);
                            }
                            (a00, a01, a10, a11, a20, a21, a30, a31, a40, a41, a50, a51)
                        } else {
                            (b0, b1, b0, b1, b0, b1, b0, b1, b0, b1, b0, b1)
                        };

                    let mut wp = panel_base;
                    for k in 0..k_dim {
                        let vw0 = _mm256_loadu_ps(wp);
                        let vw1 = _mm256_loadu_ps(wp.add(8));
                        wp = wp.add(16);

                        let vx0 = _mm256_broadcast_ss(&*x0.add(k));
                        c00 = _mm256_fmadd_ps(vx0, vw0, c00); c01 = _mm256_fmadd_ps(vx0, vw1, c01);
                        let vx1 = _mm256_broadcast_ss(&*x1.add(k));
                        c10 = _mm256_fmadd_ps(vx1, vw0, c10); c11 = _mm256_fmadd_ps(vx1, vw1, c11);
                        let vx2 = _mm256_broadcast_ss(&*x2.add(k));
                        c20 = _mm256_fmadd_ps(vx2, vw0, c20); c21 = _mm256_fmadd_ps(vx2, vw1, c21);
                        let vx3 = _mm256_broadcast_ss(&*x3.add(k));
                        c30 = _mm256_fmadd_ps(vx3, vw0, c30); c31 = _mm256_fmadd_ps(vx3, vw1, c31);
                        let vx4 = _mm256_broadcast_ss(&*x4.add(k));
                        c40 = _mm256_fmadd_ps(vx4, vw0, c40); c41 = _mm256_fmadd_ps(vx4, vw1, c41);
                        let vx5 = _mm256_broadcast_ss(&*x5.add(k));
                        c50 = _mm256_fmadd_ps(vx5, vw0, c50); c51 = _mm256_fmadd_ps(vx5, vw1, c51);
                    }

                    if apply_silu {
                        c00 = silu_ps_avx2(c00); c01 = silu_ps_avx2(c01);
                        c10 = silu_ps_avx2(c10); c11 = silu_ps_avx2(c11);
                        c20 = silu_ps_avx2(c20); c21 = silu_ps_avx2(c21);
                        c30 = silu_ps_avx2(c30); c31 = silu_ps_avx2(c31);
                        c40 = silu_ps_avx2(c40); c41 = silu_ps_avx2(c41);
                        c50 = silu_ps_avx2(c50); c51 = silu_ps_avx2(c51);
                    }

                    _mm256_storeu_ps(y0.add(o), c00); _mm256_storeu_ps(y0.add(o + 8), c01);
                    _mm256_storeu_ps(y1.add(o), c10); _mm256_storeu_ps(y1.add(o + 8), c11);
                    _mm256_storeu_ps(y2.add(o), c20); _mm256_storeu_ps(y2.add(o + 8), c21);
                    _mm256_storeu_ps(y3.add(o), c30); _mm256_storeu_ps(y3.add(o + 8), c31);
                    _mm256_storeu_ps(y4.add(o), c40); _mm256_storeu_ps(y4.add(o + 8), c41);
                    _mm256_storeu_ps(y5.add(o), c50); _mm256_storeu_ps(y5.add(o + 8), c51);
                    t += 6;
                }
            }

            if has_tail8 {
                let o = n16 * 16;
                let panel_base = w_base.add(n16 * k_dim * 16);
                let b0 = match b_ptr {
                    Some(bp) => _mm256_loadu_ps(bp.add(o)),
                    None => _mm256_setzero_ps(),
                };
                let mut t = t_blk;
                while t < blk_end {
                    let x0 = x_ptr.add(t * k_dim);
                    let x1 = x0.add(k_dim);
                    let x2 = x1.add(k_dim);
                    let x3 = x2.add(k_dim);
                    let x4 = x3.add(k_dim);
                    let x5 = x4.add(k_dim);

                    let y0 = y_ptr.add(t * out_dim);
                    let y1 = y0.add(out_dim);
                    let y2 = y1.add(out_dim);
                    let y3 = y2.add(out_dim);
                    let y4 = y3.add(out_dim);
                    let y5 = y4.add(out_dim);

                    let (mut c0, mut c1, mut c2, mut c3, mut c4, mut c5) = if accumulate {
                        let (mut a0, mut a1, mut a2, mut a3, mut a4, mut a5) = (
                            _mm256_loadu_ps(y0.add(o)), _mm256_loadu_ps(y1.add(o)),
                            _mm256_loadu_ps(y2.add(o)), _mm256_loadu_ps(y3.add(o)),
                            _mm256_loadu_ps(y4.add(o)), _mm256_loadu_ps(y5.add(o)),
                        );
                        if b_ptr.is_some() {
                            a0 = _mm256_add_ps(a0, b0); a1 = _mm256_add_ps(a1, b0);
                            a2 = _mm256_add_ps(a2, b0); a3 = _mm256_add_ps(a3, b0);
                            a4 = _mm256_add_ps(a4, b0); a5 = _mm256_add_ps(a5, b0);
                        }
                        (a0, a1, a2, a3, a4, a5)
                    } else {
                        (b0, b0, b0, b0, b0, b0)
                    };
                    let mut wp = panel_base;
                    for k in 0..k_dim {
                        let vw = _mm256_loadu_ps(wp);
                        wp = wp.add(8);
                        c0 = _mm256_fmadd_ps(_mm256_broadcast_ss(&*x0.add(k)), vw, c0);
                        c1 = _mm256_fmadd_ps(_mm256_broadcast_ss(&*x1.add(k)), vw, c1);
                        c2 = _mm256_fmadd_ps(_mm256_broadcast_ss(&*x2.add(k)), vw, c2);
                        c3 = _mm256_fmadd_ps(_mm256_broadcast_ss(&*x3.add(k)), vw, c3);
                        c4 = _mm256_fmadd_ps(_mm256_broadcast_ss(&*x4.add(k)), vw, c4);
                        c5 = _mm256_fmadd_ps(_mm256_broadcast_ss(&*x5.add(k)), vw, c5);
                    }
                    if apply_silu {
                        c0 = silu_ps_avx2(c0); c1 = silu_ps_avx2(c1); c2 = silu_ps_avx2(c2);
                        c3 = silu_ps_avx2(c3); c4 = silu_ps_avx2(c4); c5 = silu_ps_avx2(c5);
                    }
                    _mm256_storeu_ps(y0.add(o), c0); _mm256_storeu_ps(y1.add(o), c1);
                    _mm256_storeu_ps(y2.add(o), c2); _mm256_storeu_ps(y3.add(o), c3);
                    _mm256_storeu_ps(y4.add(o), c4); _mm256_storeu_ps(y5.add(o), c5);
                    t += 6;
                }
            }
            t_blk = blk_end;
        }

        let mut t = full6_end;

        while t + 2 <= rows {
            let x0 = x_ptr.add(t * k_dim);
            let x1 = x0.add(k_dim);
            let y0 = y_ptr.add(t * out_dim);
            let y1 = y0.add(out_dim);
            for p in 0..n16 {
                let o = p * 16;
                let (mut c00, mut c01, mut c10, mut c11) = if accumulate {
                    let (mut a00, mut a01) = (_mm256_loadu_ps(y0.add(o)), _mm256_loadu_ps(y0.add(o + 8)));
                    let (mut a10, mut a11) = (_mm256_loadu_ps(y1.add(o)), _mm256_loadu_ps(y1.add(o + 8)));
                    if let Some(bp) = b_ptr {
                        let (b0, b1) = (_mm256_loadu_ps(bp.add(o)), _mm256_loadu_ps(bp.add(o + 8)));
                        a00 = _mm256_add_ps(a00, b0); a01 = _mm256_add_ps(a01, b1);
                        a10 = _mm256_add_ps(a10, b0); a11 = _mm256_add_ps(a11, b1);
                    }
                    (a00, a01, a10, a11)
                } else if let Some(bp) = b_ptr {
                    let (b0, b1) = (_mm256_loadu_ps(bp.add(o)), _mm256_loadu_ps(bp.add(o + 8)));
                    (b0, b1, b0, b1)
                } else {
                    let z = _mm256_setzero_ps();
                    (z, z, z, z)
                };
                let mut wp = w_base.add(p * k_dim * 16);
                for k in 0..k_dim {
                    let vw0 = _mm256_loadu_ps(wp);
                    let vw1 = _mm256_loadu_ps(wp.add(8));
                    wp = wp.add(16);
                    let vx0 = _mm256_broadcast_ss(&*x0.add(k));
                    c00 = _mm256_fmadd_ps(vx0, vw0, c00); c01 = _mm256_fmadd_ps(vx0, vw1, c01);
                    let vx1 = _mm256_broadcast_ss(&*x1.add(k));
                    c10 = _mm256_fmadd_ps(vx1, vw0, c10); c11 = _mm256_fmadd_ps(vx1, vw1, c11);
                }
                if apply_silu {
                    c00 = silu_ps_avx2(c00); c01 = silu_ps_avx2(c01);
                    c10 = silu_ps_avx2(c10); c11 = silu_ps_avx2(c11);
                }
                _mm256_storeu_ps(y0.add(o), c00); _mm256_storeu_ps(y0.add(o + 8), c01);
                _mm256_storeu_ps(y1.add(o), c10); _mm256_storeu_ps(y1.add(o + 8), c11);
            }
            if has_tail8 {
                let o = n16 * 16;
                let (mut c0, mut c1) = if accumulate {
                    let (mut a0, mut a1) = (_mm256_loadu_ps(y0.add(o)), _mm256_loadu_ps(y1.add(o)));
                    if let Some(bp) = b_ptr {
                        let b0 = _mm256_loadu_ps(bp.add(o));
                        a0 = _mm256_add_ps(a0, b0); a1 = _mm256_add_ps(a1, b0);
                    }
                    (a0, a1)
                } else if let Some(bp) = b_ptr {
                    let b0 = _mm256_loadu_ps(bp.add(o));
                    (b0, b0)
                } else {
                    let z = _mm256_setzero_ps();
                    (z, z)
                };
                let mut wp = w_base.add(n16 * k_dim * 16);
                for k in 0..k_dim {
                    let vw = _mm256_loadu_ps(wp);
                    wp = wp.add(8);
                    c0 = _mm256_fmadd_ps(_mm256_broadcast_ss(&*x0.add(k)), vw, c0);
                    c1 = _mm256_fmadd_ps(_mm256_broadcast_ss(&*x1.add(k)), vw, c1);
                }
                if apply_silu {
                    c0 = silu_ps_avx2(c0); c1 = silu_ps_avx2(c1);
                }
                _mm256_storeu_ps(y0.add(o), c0); _mm256_storeu_ps(y1.add(o), c1);
            }
            t += 2;
        }

        if t < rows {
            let x0 = x_ptr.add(t * k_dim);
            let y0 = y_ptr.add(t * out_dim);
            for p in 0..n16 {
                let o = p * 16;
                let (mut c00, mut c01) = if accumulate {
                    let (mut a00, mut a01) = (_mm256_loadu_ps(y0.add(o)), _mm256_loadu_ps(y0.add(o + 8)));
                    if let Some(bp) = b_ptr {
                        a00 = _mm256_add_ps(a00, _mm256_loadu_ps(bp.add(o)));
                        a01 = _mm256_add_ps(a01, _mm256_loadu_ps(bp.add(o + 8)));
                    }
                    (a00, a01)
                } else if let Some(bp) = b_ptr {
                    (_mm256_loadu_ps(bp.add(o)), _mm256_loadu_ps(bp.add(o + 8)))
                } else {
                    (_mm256_setzero_ps(), _mm256_setzero_ps())
                };
                let mut wp = w_base.add(p * k_dim * 16);
                for k in 0..k_dim {
                    let vw0 = _mm256_loadu_ps(wp);
                    let vw1 = _mm256_loadu_ps(wp.add(8));
                    wp = wp.add(16);
                    let vx0 = _mm256_broadcast_ss(&*x0.add(k));
                    c00 = _mm256_fmadd_ps(vx0, vw0, c00); c01 = _mm256_fmadd_ps(vx0, vw1, c01);
                }
                if apply_silu {
                    c00 = silu_ps_avx2(c00); c01 = silu_ps_avx2(c01);
                }
                _mm256_storeu_ps(y0.add(o), c00); _mm256_storeu_ps(y0.add(o + 8), c01);
            }
            if has_tail8 {
                let o = n16 * 16;
                let mut c0 = if accumulate {
                    let mut a0 = _mm256_loadu_ps(y0.add(o));
                    if let Some(bp) = b_ptr {
                        a0 = _mm256_add_ps(a0, _mm256_loadu_ps(bp.add(o)));
                    }
                    a0
                } else if let Some(bp) = b_ptr {
                    _mm256_loadu_ps(bp.add(o))
                } else {
                    _mm256_setzero_ps()
                };
                let mut wp = w_base.add(n16 * k_dim * 16);
                for k in 0..k_dim {
                    let vw = _mm256_loadu_ps(wp);
                    wp = wp.add(8);
                    c0 = _mm256_fmadd_ps(_mm256_broadcast_ss(&*x0.add(k)), vw, c0);
                }
                if apply_silu {
                    c0 = silu_ps_avx2(c0);
                }
                _mm256_storeu_ps(y0.add(o), c0);
            }
        }
    }

    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn layernorm_avx2(
        x: &[f32],
        rows: usize,
        ln: &LayerNorm,
        y: &mut [f32],
        apply_silu: bool,
        add_res: Option<&[f32]>,
    ) {
        let dim = ln.dim;
        let inv_d = 1.0 / (dim as f32);
        let x_ptr = x.as_ptr();
        let y_ptr = y.as_mut_ptr();
        let w_ptr = ln.weight.as_ptr();
        let b_ptr = ln.bias.as_ptr();
        let r_ptr = add_res.map(<[f32]>::as_ptr);

        if dim == 48 {
            let (w0, w1, w2, w3, w4, w5) = (
                _mm256_loadu_ps(w_ptr), _mm256_loadu_ps(w_ptr.add(8)),
                _mm256_loadu_ps(w_ptr.add(16)), _mm256_loadu_ps(w_ptr.add(24)),
                _mm256_loadu_ps(w_ptr.add(32)), _mm256_loadu_ps(w_ptr.add(40)),
            );
            let (b0, b1, b2, b3, b4, b5) = (
                _mm256_loadu_ps(b_ptr), _mm256_loadu_ps(b_ptr.add(8)),
                _mm256_loadu_ps(b_ptr.add(16)), _mm256_loadu_ps(b_ptr.add(24)),
                _mm256_loadu_ps(b_ptr.add(32)), _mm256_loadu_ps(b_ptr.add(40)),
            );
            for t in 0..rows {
                let off = t * 48;
                let xr = x_ptr.add(off);
                let yr = y_ptr.add(off);
                let v0 = _mm256_loadu_ps(xr);
                let v1 = _mm256_loadu_ps(xr.add(8));
                let v2 = _mm256_loadu_ps(xr.add(16));
                let v3 = _mm256_loadu_ps(xr.add(24));
                let v4 = _mm256_loadu_ps(xr.add(32));
                let v5 = _mm256_loadu_ps(xr.add(40));

                let s = _mm256_add_ps(
                    _mm256_add_ps(_mm256_add_ps(v0, v1), _mm256_add_ps(v2, v3)),
                    _mm256_add_ps(v4, v5),
                );
                let vm = _mm256_set1_ps(hsum_ps_avx2(s) * inv_d);
                let d0 = _mm256_sub_ps(v0, vm);
                let d1 = _mm256_sub_ps(v1, vm);
                let d2 = _mm256_sub_ps(v2, vm);
                let d3 = _mm256_sub_ps(v3, vm);
                let d4 = _mm256_sub_ps(v4, vm);
                let d5 = _mm256_sub_ps(v5, vm);

                let mut vv = _mm256_mul_ps(d0, d0);
                vv = _mm256_fmadd_ps(d1, d1, vv);
                vv = _mm256_fmadd_ps(d2, d2, vv);
                vv = _mm256_fmadd_ps(d3, d3, vv);
                vv = _mm256_fmadd_ps(d4, d4, vv);
                vv = _mm256_fmadd_ps(d5, d5, vv);
                let vinv = rsqrt_nr_bcast_avx2(hsum_ps_avx2(vv) * inv_d + LN_EPS);

                let mut o0 = _mm256_fmadd_ps(_mm256_mul_ps(d0, vinv), w0, b0);
                let mut o1 = _mm256_fmadd_ps(_mm256_mul_ps(d1, vinv), w1, b1);
                let mut o2 = _mm256_fmadd_ps(_mm256_mul_ps(d2, vinv), w2, b2);
                let mut o3 = _mm256_fmadd_ps(_mm256_mul_ps(d3, vinv), w3, b3);
                let mut o4 = _mm256_fmadd_ps(_mm256_mul_ps(d4, vinv), w4, b4);
                let mut o5 = _mm256_fmadd_ps(_mm256_mul_ps(d5, vinv), w5, b5);

                if apply_silu {
                    o0 = silu_ps_avx2(o0); o1 = silu_ps_avx2(o1); o2 = silu_ps_avx2(o2);
                    o3 = silu_ps_avx2(o3); o4 = silu_ps_avx2(o4); o5 = silu_ps_avx2(o5);
                }
                if let Some(rp) = r_ptr {
                    let rr = rp.add(off);
                    o0 = _mm256_add_ps(o0, _mm256_loadu_ps(rr));
                    o1 = _mm256_add_ps(o1, _mm256_loadu_ps(rr.add(8)));
                    o2 = _mm256_add_ps(o2, _mm256_loadu_ps(rr.add(16)));
                    o3 = _mm256_add_ps(o3, _mm256_loadu_ps(rr.add(24)));
                    o4 = _mm256_add_ps(o4, _mm256_loadu_ps(rr.add(32)));
                    o5 = _mm256_add_ps(o5, _mm256_loadu_ps(rr.add(40)));
                }
                _mm256_storeu_ps(yr, o0); _mm256_storeu_ps(yr.add(8), o1);
                _mm256_storeu_ps(yr.add(16), o2); _mm256_storeu_ps(yr.add(24), o3);
                _mm256_storeu_ps(yr.add(32), o4); _mm256_storeu_ps(yr.add(40), o5);
            }
            return;
        }

        if dim == 40 {
            let (w0, w1, w2, w3, w4) = (
                _mm256_loadu_ps(w_ptr), _mm256_loadu_ps(w_ptr.add(8)),
                _mm256_loadu_ps(w_ptr.add(16)), _mm256_loadu_ps(w_ptr.add(24)),
                _mm256_loadu_ps(w_ptr.add(32)),
            );
            let (b0, b1, b2, b3, b4) = (
                _mm256_loadu_ps(b_ptr), _mm256_loadu_ps(b_ptr.add(8)),
                _mm256_loadu_ps(b_ptr.add(16)), _mm256_loadu_ps(b_ptr.add(24)),
                _mm256_loadu_ps(b_ptr.add(32)),
            );
            for t in 0..rows {
                let off = t * 40;
                let xr = x_ptr.add(off);
                let yr = y_ptr.add(off);
                let v0 = _mm256_loadu_ps(xr);
                let v1 = _mm256_loadu_ps(xr.add(8));
                let v2 = _mm256_loadu_ps(xr.add(16));
                let v3 = _mm256_loadu_ps(xr.add(24));
                let v4 = _mm256_loadu_ps(xr.add(32));

                let s = _mm256_add_ps(_mm256_add_ps(_mm256_add_ps(v0, v1), _mm256_add_ps(v2, v3)), v4);
                let vm = _mm256_set1_ps(hsum_ps_avx2(s) * inv_d);
                let d0 = _mm256_sub_ps(v0, vm);
                let d1 = _mm256_sub_ps(v1, vm);
                let d2 = _mm256_sub_ps(v2, vm);
                let d3 = _mm256_sub_ps(v3, vm);
                let d4 = _mm256_sub_ps(v4, vm);
                let mut vv = _mm256_mul_ps(d0, d0);
                vv = _mm256_fmadd_ps(d1, d1, vv);
                vv = _mm256_fmadd_ps(d2, d2, vv);
                vv = _mm256_fmadd_ps(d3, d3, vv);
                vv = _mm256_fmadd_ps(d4, d4, vv);
                let vinv = rsqrt_nr_bcast_avx2(hsum_ps_avx2(vv) * inv_d + LN_EPS);

                let mut o0 = _mm256_fmadd_ps(_mm256_mul_ps(d0, vinv), w0, b0);
                let mut o1 = _mm256_fmadd_ps(_mm256_mul_ps(d1, vinv), w1, b1);
                let mut o2 = _mm256_fmadd_ps(_mm256_mul_ps(d2, vinv), w2, b2);
                let mut o3 = _mm256_fmadd_ps(_mm256_mul_ps(d3, vinv), w3, b3);
                let mut o4 = _mm256_fmadd_ps(_mm256_mul_ps(d4, vinv), w4, b4);
                if apply_silu {
                    o0 = silu_ps_avx2(o0); o1 = silu_ps_avx2(o1); o2 = silu_ps_avx2(o2);
                    o3 = silu_ps_avx2(o3); o4 = silu_ps_avx2(o4);
                }
                if let Some(rp) = r_ptr {
                    let rr = rp.add(off);
                    o0 = _mm256_add_ps(o0, _mm256_loadu_ps(rr));
                    o1 = _mm256_add_ps(o1, _mm256_loadu_ps(rr.add(8)));
                    o2 = _mm256_add_ps(o2, _mm256_loadu_ps(rr.add(16)));
                    o3 = _mm256_add_ps(o3, _mm256_loadu_ps(rr.add(24)));
                    o4 = _mm256_add_ps(o4, _mm256_loadu_ps(rr.add(32)));
                }
                _mm256_storeu_ps(yr, o0); _mm256_storeu_ps(yr.add(8), o1);
                _mm256_storeu_ps(yr.add(16), o2); _mm256_storeu_ps(yr.add(24), o3);
                _mm256_storeu_ps(yr.add(32), o4);
            }
            return;
        }

        super::layernorm_scalar(x, rows, ln, y, apply_silu, add_res);
    }

    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn f32_head_avx2(
        x: &[f32],
        rows: usize,
        head: &F32Head,
        y: &mut [f32],
        accumulate: bool,
    ) {
        let kp = head.in_pad;
        debug_assert!(kp % 8 == 0);
        let w_ptr = head.weight.as_ptr();
        let x_ptr = x.as_ptr();
        let y_ptr = y.as_mut_ptr();
        let vbias = _mm_set1_ps(head.bias);

        let mut t = 0usize;
        while t + 4 <= rows {
            let x0 = x_ptr.add(t * kp);
            let x1 = x0.add(kp);
            let x2 = x1.add(kp);
            let x3 = x2.add(kp);
            let (mut a0, mut a1, mut a2, mut a3) = (
                _mm256_setzero_ps(), _mm256_setzero_ps(), _mm256_setzero_ps(), _mm256_setzero_ps(),
            );
            let mut k = 0usize;
            while k < kp {
                let vw = _mm256_loadu_ps(w_ptr.add(k));
                a0 = _mm256_fmadd_ps(_mm256_loadu_ps(x0.add(k)), vw, a0);
                a1 = _mm256_fmadd_ps(_mm256_loadu_ps(x1.add(k)), vw, a1);
                a2 = _mm256_fmadd_ps(_mm256_loadu_ps(x2.add(k)), vw, a2);
                a3 = _mm256_fmadd_ps(_mm256_loadu_ps(x3.add(k)), vw, a3);
                k += 8;
            }
            let mut r = _mm_add_ps(hsum4_avx2(a0, a1, a2, a3), vbias);
            if accumulate {
                r = _mm_add_ps(r, _mm_loadu_ps(y_ptr.add(t)));
            }
            _mm_storeu_ps(y_ptr.add(t), r);
            t += 4;
        }
        while t < rows {
            let xr = x_ptr.add(t * kp);
            let mut acc = _mm256_setzero_ps();
            let mut k = 0usize;
            while k < kp {
                acc = _mm256_fmadd_ps(_mm256_loadu_ps(xr.add(k)), _mm256_loadu_ps(w_ptr.add(k)), acc);
                k += 8;
            }
            let v = hsum_ps_avx2(acc) + head.bias;
            if accumulate {
                *y_ptr.add(t) += v;
            } else {
                *y_ptr.add(t) = v;
            }
            t += 1;
        }
    }

    /// Vectorized in-place softmax over `scores[0..k]` returning `denom` for exact softmax-identity entropy.
    #[inline]
    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn softmax_inplace_avx2(scores: &mut [f32], k: usize, mx: f32) -> f32 {
        let ptr = scores.as_mut_ptr();
        let vmx = _mm256_set1_ps(mx);
        let mut vden = _mm256_setzero_ps();
        let mut i = 0usize;
        while i + 8 <= k {
            let e = exp_ps_avx2(_mm256_sub_ps(_mm256_loadu_ps(ptr.add(i)), vmx));
            _mm256_storeu_ps(ptr.add(i), e);
            vden = _mm256_add_ps(vden, e);
            i += 8;
        }
        let rem = k - i;
        if rem > 0 {
            let mut tmp = [mx; 8];
            for j in 0..rem {
                tmp[j] = *ptr.add(i + j);
            }
            let mask = _mm256_castsi256_ps(_mm256_loadu_si256(TAIL_MASK8[rem].as_ptr() as *const __m256i));
            let e = _mm256_and_ps(
                exp_ps_avx2(_mm256_sub_ps(_mm256_loadu_ps(tmp.as_ptr()), vmx)),
                mask,
            );
            vden = _mm256_add_ps(vden, e);
            _mm256_storeu_ps(tmp.as_mut_ptr(), e);
            for j in 0..rem {
                *ptr.add(i + j) = tmp[j];
            }
        }
        let denom = hsum_ps_avx2(vden);
        let inv_den = 1.0 / denom;
        let vinv = _mm256_set1_ps(inv_den);
        i = 0;
        while i + 8 <= k {
            _mm256_storeu_ps(ptr.add(i), _mm256_mul_ps(_mm256_loadu_ps(ptr.add(i)), vinv));
            i += 8;
        }
        while i < k {
            *ptr.add(i) *= inv_den;
            i += 1;
        }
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
        let t01 = _mm_hadd_ps(s0, s1);
        let t23 = _mm_hadd_ps(s2, s3);
        _mm_hadd_ps(t01, t23)
    }

    #[inline]
    #[target_feature(enable = "avx2")]
    unsafe fn hsum1_sse(s4: __m128) -> f32 {
        let shuf = _mm_movehdup_ps(s4);
        let s2 = _mm_add_ps(s4, shuf);
        let shuf2 = _mm_movehl_ps(shuf, s2);
        _mm_cvtss_f32(_mm_add_ss(s2, shuf2))
    }

    /// Accumulate 4 queries' `V` outputs simultaneously (4x fewer strided `V` loads!).
    #[inline]
    #[target_feature(enable = "avx2,fma")]
    unsafe fn accum_v12_x4_avx2(
        w0: *const f32,
        w1: *const f32,
        w2: *const f32,
        w3: *const f32,
        k: usize,
        vb_base: *const f32,
        dst0: *mut f32,
    ) {
        let (mut a0_8, mut a0_4) = (_mm256_setzero_ps(), _mm_setzero_ps());
        let (mut a1_8, mut a1_4) = (_mm256_setzero_ps(), _mm_setzero_ps());
        let (mut a2_8, mut a2_4) = (_mm256_setzero_ps(), _mm_setzero_ps());
        let (mut a3_8, mut a3_4) = (_mm256_setzero_ps(), _mm_setzero_ps());
        let mut vb_ptr = vb_base;
        for b in 0..k {
            let v8 = _mm256_loadu_ps(vb_ptr);
            let v4 = _mm_loadu_ps(vb_ptr.add(8));
            vb_ptr = vb_ptr.add(144);

            let bw0 = _mm256_broadcast_ss(&*w0.add(b));
            a0_8 = _mm256_fmadd_ps(bw0, v8, a0_8);
            a0_4 = _mm_fmadd_ps(_mm256_castps256_ps128(bw0), v4, a0_4);

            let bw1 = _mm256_broadcast_ss(&*w1.add(b));
            a1_8 = _mm256_fmadd_ps(bw1, v8, a1_8);
            a1_4 = _mm_fmadd_ps(_mm256_castps256_ps128(bw1), v4, a1_4);

            let bw2 = _mm256_broadcast_ss(&*w2.add(b));
            a2_8 = _mm256_fmadd_ps(bw2, v8, a2_8);
            a2_4 = _mm_fmadd_ps(_mm256_castps256_ps128(bw2), v4, a2_4);

            let bw3 = _mm256_broadcast_ss(&*w3.add(b));
            a3_8 = _mm256_fmadd_ps(bw3, v8, a3_8);
            a3_4 = _mm_fmadd_ps(_mm256_castps256_ps128(bw3), v4, a3_4);
        }
        _mm256_storeu_ps(dst0, a0_8);
        _mm_storeu_ps(dst0.add(8), a0_4);
        let dst1 = dst0.add(D_MODEL);
        _mm256_storeu_ps(dst1, a1_8);
        _mm_storeu_ps(dst1.add(8), a1_4);
        let dst2 = dst1.add(D_MODEL);
        _mm256_storeu_ps(dst2, a2_8);
        _mm_storeu_ps(dst2.add(8), a2_4);
        let dst3 = dst2.add(D_MODEL);
        _mm256_storeu_ps(dst3, a3_8);
        _mm_storeu_ps(dst3.add(8), a3_4);
    }

    /// Accumulate 2 queries' `V` outputs simultaneously (2x fewer strided `V` loads).
    #[inline]
    #[target_feature(enable = "avx2,fma")]
    unsafe fn accum_v12_x2_avx2(
        w0: *const f32,
        w1: *const f32,
        k: usize,
        vb_base: *const f32,
        dst0: *mut f32,
    ) {
        let (mut a0_8, mut a0_4) = (_mm256_setzero_ps(), _mm_setzero_ps());
        let (mut a1_8, mut a1_4) = (_mm256_setzero_ps(), _mm_setzero_ps());
        let mut vb_ptr = vb_base;
        for b in 0..k {
            let v8 = _mm256_loadu_ps(vb_ptr);
            let v4 = _mm_loadu_ps(vb_ptr.add(8));
            vb_ptr = vb_ptr.add(144);

            let bw0 = _mm256_broadcast_ss(&*w0.add(b));
            a0_8 = _mm256_fmadd_ps(bw0, v8, a0_8);
            a0_4 = _mm_fmadd_ps(_mm256_castps256_ps128(bw0), v4, a0_4);

            let bw1 = _mm256_broadcast_ss(&*w1.add(b));
            a1_8 = _mm256_fmadd_ps(bw1, v8, a1_8);
            a1_4 = _mm_fmadd_ps(_mm256_castps256_ps128(bw1), v4, a1_4);
        }
        _mm256_storeu_ps(dst0, a0_8);
        _mm_storeu_ps(dst0.add(8), a0_4);
        let dst1 = dst0.add(D_MODEL);
        _mm256_storeu_ps(dst1, a1_8);
        _mm_storeu_ps(dst1.add(8), a1_4);
    }

    /// Accumulate `out[a] = sum_{b=0..k} w[b] * V[b]` (12 floats).
    #[inline]
    #[target_feature(enable = "avx2,fma")]
    unsafe fn accum_v12_avx2(w: *const f32, k: usize, vb_base: *const f32, dst: *mut f32) {
        let (mut acc8_0, mut acc8_1) = (_mm256_setzero_ps(), _mm256_setzero_ps());
        let (mut acc4_0, mut acc4_1) = (_mm_setzero_ps(), _mm_setzero_ps());
        let mut vb_ptr = vb_base;
        let mut b = 0usize;
        while b + 2 <= k {
            let w0 = _mm256_broadcast_ss(&*w.add(b));
            let w1 = _mm256_broadcast_ss(&*w.add(b + 1));
            acc8_0 = _mm256_fmadd_ps(w0, _mm256_loadu_ps(vb_ptr), acc8_0);
            acc4_0 = _mm_fmadd_ps(_mm256_castps256_ps128(w0), _mm_loadu_ps(vb_ptr.add(8)), acc4_0);
            let vb1 = vb_ptr.add(144);
            acc8_1 = _mm256_fmadd_ps(w1, _mm256_loadu_ps(vb1), acc8_1);
            acc4_1 = _mm_fmadd_ps(_mm256_castps256_ps128(w1), _mm_loadu_ps(vb1.add(8)), acc4_1);
            vb_ptr = vb_ptr.add(288);
            b += 2;
        }
        if b < k {
            let w0 = _mm256_broadcast_ss(&*w.add(b));
            acc8_0 = _mm256_fmadd_ps(w0, _mm256_loadu_ps(vb_ptr), acc8_0);
            acc4_0 = _mm_fmadd_ps(_mm256_castps256_ps128(w0), _mm_loadu_ps(vb_ptr.add(8)), acc4_0);
        }
        _mm256_storeu_ps(dst, _mm256_add_ps(acc8_0, acc8_1));
        _mm_storeu_ps(dst.add(8), _mm_add_ps(acc4_0, acc4_1));
    }

    /// Transposed-`K` in-register AVX2 4-head set attention:
    /// - `k == 1`: direct V copy
    /// - `k == 2`: all 4 heads x 2 queries = 8 sigmoids in ONE `exp_ps_avx2`
    /// - `k in 3..=8`: transpose `K` to `[12][8]`, 4-query batched FMA, 100% in-register softmax (zero `hadd_ps`!)
    /// - `k in 9..=16`: transpose `K` to `[12][16]`, 2-query batched FMA, 100% in-register 2-YMM softmax
    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn set_attention_avx2(
        qkv: &[f32],
        slot_ranges: &[(usize, usize)],
        out: &mut [f32],
    ) {
        let scale = (D_HEAD as f32).sqrt().recip();
        let vscale8 = _mm256_set1_ps(scale);
        let vscale4 = _mm_set1_ps(scale);
        let neg_inf = _mm256_set1_ps(-1e30_f32);
        let qkv_ptr = qkv.as_ptr();
        let out_ptr = out.as_mut_ptr();
        let mut scores_heap = Vec::new();

        for &(cs, ce) in slot_ranges {
            let k = ce - cs;
            if k == 0 {
                continue;
            }
            if k == 1 {
                let src = &qkv[cs * 144 + 96..cs * 144 + 144];
                out[cs * D_MODEL..(cs + 1) * D_MODEL].copy_from_slice(src);
                continue;
            }

            if k == 2 {
                let r0 = qkv_ptr.add(cs * 144);
                let r1 = r0.add(144);
                let o0 = out_ptr.add(cs * D_MODEL);
                let o1 = o0.add(D_MODEL);
                let mut diffs = [0.0f32; 8];
                for h in 0..N_HEADS {
                    let q_off = h * D_HEAD;
                    let k_off = D_MODEL + h * D_HEAD;
                    let k0 = r0.add(k_off);
                    let k1 = r1.add(k_off);

                    let q0_8 = _mm256_mul_ps(_mm256_loadu_ps(r0.add(q_off)), vscale8);
                    let q0_4 = _mm_mul_ps(_mm_loadu_ps(r0.add(q_off + 8)), vscale4);
                    let q1_8 = _mm256_mul_ps(_mm256_loadu_ps(r1.add(q_off)), vscale8);
                    let q1_4 = _mm_mul_ps(_mm_loadu_ps(r1.add(q_off + 8)), vscale4);

                    let d = hsum4_sse(
                        partial12(q0_8, q0_4, k0),
                        partial12(q0_8, q0_4, k1),
                        partial12(q1_8, q1_4, k0),
                        partial12(q1_8, q1_4, k1),
                    );
                    let mut arr = [0.0f32; 4];
                    _mm_storeu_ps(arr.as_mut_ptr(), d);
                    diffs[h * 2] = arr[1] - arr[0];
                    diffs[h * 2 + 1] = arr[3] - arr[2];
                }
                let one = _mm256_set1_ps(1.0);
                let den = _mm256_add_ps(one, exp_ps_avx2(_mm256_loadu_ps(diffs.as_ptr())));
                let p0v = rcp_nr_avx2(den);
                let mut p0s = [0.0f32; 8];
                _mm256_storeu_ps(p0s.as_mut_ptr(), p0v);

                for h in 0..N_HEADS {
                    let q_off = h * D_HEAD;
                    let v_off = 2 * D_MODEL + h * D_HEAD;
                    let v0_8 = _mm256_loadu_ps(r0.add(v_off));
                    let v0_4 = _mm_loadu_ps(r0.add(v_off + 8));
                    let v1_8 = _mm256_loadu_ps(r1.add(v_off));
                    let v1_4 = _mm_loadu_ps(r1.add(v_off + 8));

                    let w00 = p0s[h * 2];
                    let w01 = 1.0 - w00;
                    _mm256_storeu_ps(o0.add(q_off), _mm256_fmadd_ps(_mm256_set1_ps(w01), v1_8, _mm256_mul_ps(_mm256_set1_ps(w00), v0_8)));
                    _mm_storeu_ps(o0.add(q_off + 8), _mm_fmadd_ps(_mm_set1_ps(w01), v1_4, _mm_mul_ps(_mm_set1_ps(w00), v0_4)));

                    let w10 = p0s[h * 2 + 1];
                    let w11 = 1.0 - w10;
                    _mm256_storeu_ps(o1.add(q_off), _mm256_fmadd_ps(_mm256_set1_ps(w11), v1_8, _mm256_mul_ps(_mm256_set1_ps(w10), v0_8)));
                    _mm_storeu_ps(o1.add(q_off + 8), _mm_fmadd_ps(_mm_set1_ps(w11), v1_4, _mm_mul_ps(_mm_set1_ps(w10), v0_4)));
                }
                continue;
            }

            if k <= 8 {
                let mask = _mm256_castsi256_ps(_mm256_loadu_si256(TAIL_MASK8[k].as_ptr() as *const __m256i));
                let mut kt = [[0.0f32; 8]; D_HEAD];
                let mut w4 = [[0.0f32; 8]; 4];

                for h in 0..N_HEADS {
                    let q_off = h * D_HEAD;
                    let k_off = D_MODEL + h * D_HEAD;
                    let v_off = 2 * D_MODEL + h * D_HEAD;
                    let vb_base = qkv_ptr.add(cs * 144 + v_off);

                    // Transpose & pre-scale K[0..k, 0..12] -> kt[12][8] once per head
                    for b in 0..k {
                        let kb = qkv_ptr.add((cs + b) * 144 + k_off);
                        for d in 0..D_HEAD {
                            kt[d][b] = *kb.add(d) * scale;
                        }
                    }

                    // 4-query batched Q @ K^T + in-register softmax + shared-V accumulation!
                    let mut a = 0usize;
                    while a + 4 <= k {
                        let qa0 = qkv_ptr.add((cs + a) * 144 + q_off);
                        let qa1 = qa0.add(144);
                        let qa2 = qa1.add(144);
                        let qa3 = qa2.add(144);
                        let (mut s0, mut s1, mut s2, mut s3) = (
                            _mm256_setzero_ps(), _mm256_setzero_ps(), _mm256_setzero_ps(), _mm256_setzero_ps(),
                        );
                        for d in 0..D_HEAD {
                            let vk = _mm256_loadu_ps(kt[d].as_ptr());
                            s0 = _mm256_fmadd_ps(_mm256_broadcast_ss(&*qa0.add(d)), vk, s0);
                            s1 = _mm256_fmadd_ps(_mm256_broadcast_ss(&*qa1.add(d)), vk, s1);
                            s2 = _mm256_fmadd_ps(_mm256_broadcast_ss(&*qa2.add(d)), vk, s2);
                            s3 = _mm256_fmadd_ps(_mm256_broadcast_ss(&*qa3.add(d)), vk, s3);
                        }
                        for (qi, s) in [s0, s1, s2, s3].into_iter().enumerate() {
                            let vmx = hmax_bcast_avx2(_mm256_blendv_ps(neg_inf, s, mask));
                            let e = _mm256_and_ps(exp_ps_avx2(_mm256_sub_ps(s, vmx)), mask);
                            _mm256_storeu_ps(w4[qi].as_mut_ptr(), _mm256_mul_ps(e, rcp_nr_avx2(hsum_bcast_avx2(e))));
                        }
                        accum_v12_x4_avx2(
                            w4[0].as_ptr(), w4[1].as_ptr(), w4[2].as_ptr(), w4[3].as_ptr(),
                            k, vb_base, out_ptr.add((cs + a) * D_MODEL + q_off),
                        );
                        a += 4;
                    }
                    while a + 2 <= k {
                        let qa0 = qkv_ptr.add((cs + a) * 144 + q_off);
                        let qa1 = qa0.add(144);
                        let (mut s0, mut s1) = (_mm256_setzero_ps(), _mm256_setzero_ps());
                        for d in 0..D_HEAD {
                            let vk = _mm256_loadu_ps(kt[d].as_ptr());
                            s0 = _mm256_fmadd_ps(_mm256_broadcast_ss(&*qa0.add(d)), vk, s0);
                            s1 = _mm256_fmadd_ps(_mm256_broadcast_ss(&*qa1.add(d)), vk, s1);
                        }
                        for (qi, s) in [s0, s1].into_iter().enumerate() {
                            let vmx = hmax_bcast_avx2(_mm256_blendv_ps(neg_inf, s, mask));
                            let e = _mm256_and_ps(exp_ps_avx2(_mm256_sub_ps(s, vmx)), mask);
                            _mm256_storeu_ps(w4[qi].as_mut_ptr(), _mm256_mul_ps(e, rcp_nr_avx2(hsum_bcast_avx2(e))));
                        }
                        accum_v12_x2_avx2(
                            w4[0].as_ptr(), w4[1].as_ptr(),
                            k, vb_base, out_ptr.add((cs + a) * D_MODEL + q_off),
                        );
                        a += 2;
                    }
                    if a < k {
                        let qa0 = qkv_ptr.add((cs + a) * 144 + q_off);
                        let mut s0 = _mm256_setzero_ps();
                        for d in 0..D_HEAD {
                            let vk = _mm256_loadu_ps(kt[d].as_ptr());
                            s0 = _mm256_fmadd_ps(_mm256_broadcast_ss(&*qa0.add(d)), vk, s0);
                        }
                        let vmx = hmax_bcast_avx2(_mm256_blendv_ps(neg_inf, s0, mask));
                        let e = _mm256_and_ps(exp_ps_avx2(_mm256_sub_ps(s0, vmx)), mask);
                        _mm256_storeu_ps(w4[0].as_mut_ptr(), _mm256_mul_ps(e, rcp_nr_avx2(hsum_bcast_avx2(e))));
                        accum_v12_avx2(w4[0].as_ptr(), k, vb_base, out_ptr.add((cs + a) * D_MODEL + q_off));
                    }
                }
                continue;
            }

            if k <= 16 {
                let mask1 = _mm256_castsi256_ps(_mm256_loadu_si256(TAIL_MASK8[k - 8].as_ptr() as *const __m256i));
                let mut kt0 = [[0.0f32; 8]; D_HEAD];
                let mut kt1 = [[0.0f32; 8]; D_HEAD];
                let mut w2 = [[0.0f32; 16]; 2];

                for h in 0..N_HEADS {
                    let q_off = h * D_HEAD;
                    let k_off = D_MODEL + h * D_HEAD;
                    let v_off = 2 * D_MODEL + h * D_HEAD;
                    let vb_base = qkv_ptr.add(cs * 144 + v_off);

                    for b in 0..8 {
                        let kb = qkv_ptr.add((cs + b) * 144 + k_off);
                        for d in 0..D_HEAD {
                            kt0[d][b] = *kb.add(d) * scale;
                        }
                    }
                    for b in 8..k {
                        let kb = qkv_ptr.add((cs + b) * 144 + k_off);
                        for d in 0..D_HEAD {
                            kt1[d][b - 8] = *kb.add(d) * scale;
                        }
                    }

                    let mut a = 0usize;
                    while a + 2 <= k {
                        let qa0 = qkv_ptr.add((cs + a) * 144 + q_off);
                        let qa1 = qa0.add(144);
                        let (mut s00, mut s01) = (_mm256_setzero_ps(), _mm256_setzero_ps());
                        let (mut s10, mut s11) = (_mm256_setzero_ps(), _mm256_setzero_ps());
                        for d in 0..D_HEAD {
                            let vk0 = _mm256_loadu_ps(kt0[d].as_ptr());
                            let vk1 = _mm256_loadu_ps(kt1[d].as_ptr());
                            let vq0 = _mm256_broadcast_ss(&*qa0.add(d));
                            s00 = _mm256_fmadd_ps(vq0, vk0, s00);
                            s01 = _mm256_fmadd_ps(vq0, vk1, s01);
                            let vq1 = _mm256_broadcast_ss(&*qa1.add(d));
                            s10 = _mm256_fmadd_ps(vq1, vk0, s10);
                            s11 = _mm256_fmadd_ps(vq1, vk1, s11);
                        }
                        for (qi, (sa, sb)) in [(s00, s01), (s10, s11)].into_iter().enumerate() {
                            let vmx = hmax_bcast_avx2(_mm256_max_ps(sa, _mm256_blendv_ps(neg_inf, sb, mask1)));
                            let ea = exp_ps_avx2(_mm256_sub_ps(sa, vmx));
                            let eb = _mm256_and_ps(exp_ps_avx2(_mm256_sub_ps(sb, vmx)), mask1);
                            let inv = rcp_nr_avx2(hsum_bcast_avx2(_mm256_add_ps(ea, eb)));
                            _mm256_storeu_ps(w2[qi].as_mut_ptr(), _mm256_mul_ps(ea, inv));
                            _mm256_storeu_ps(w2[qi].as_mut_ptr().add(8), _mm256_mul_ps(eb, inv));
                        }
                        accum_v12_x2_avx2(
                            w2[0].as_ptr(), w2[1].as_ptr(),
                            k, vb_base, out_ptr.add((cs + a) * D_MODEL + q_off),
                        );
                        a += 2;
                    }
                    if a < k {
                        let qa0 = qkv_ptr.add((cs + a) * 144 + q_off);
                        let (mut sa, mut sb) = (_mm256_setzero_ps(), _mm256_setzero_ps());
                        for d in 0..D_HEAD {
                            let vq0 = _mm256_broadcast_ss(&*qa0.add(d));
                            sa = _mm256_fmadd_ps(vq0, _mm256_loadu_ps(kt0[d].as_ptr()), sa);
                            sb = _mm256_fmadd_ps(vq0, _mm256_loadu_ps(kt1[d].as_ptr()), sb);
                        }
                        let vmx = hmax_bcast_avx2(_mm256_max_ps(sa, _mm256_blendv_ps(neg_inf, sb, mask1)));
                        let ea = exp_ps_avx2(_mm256_sub_ps(sa, vmx));
                        let eb = _mm256_and_ps(exp_ps_avx2(_mm256_sub_ps(sb, vmx)), mask1);
                        let inv = rcp_nr_avx2(hsum_bcast_avx2(_mm256_add_ps(ea, eb)));
                        _mm256_storeu_ps(w2[0].as_mut_ptr(), _mm256_mul_ps(ea, inv));
                        _mm256_storeu_ps(w2[0].as_mut_ptr().add(8), _mm256_mul_ps(eb, inv));
                        accum_v12_avx2(w2[0].as_ptr(), k, vb_base, out_ptr.add((cs + a) * D_MODEL + q_off));
                    }
                }
                continue;
            }

            // General fallback for synthetic k > 16
            scores_heap.resize(k, 0.0);
            let sc_ptr = scores_heap.as_mut_ptr();
            for h in 0..N_HEADS {
                let q_off = h * D_HEAD;
                let k_off = D_MODEL + h * D_HEAD;
                let v_off = 2 * D_MODEL + h * D_HEAD;
                let vb_base = qkv_ptr.add(cs * 144 + v_off);
                for a in 0..k {
                    let qa = qkv_ptr.add((cs + a) * 144 + q_off);
                    let qa8 = _mm256_mul_ps(_mm256_loadu_ps(qa), vscale8);
                    let qa4 = _mm_mul_ps(_mm_loadu_ps(qa.add(8)), vscale4);
                    let mut mx = f32::NEG_INFINITY;
                    let mut kb_ptr = qkv_ptr.add(cs * 144 + k_off);
                    for b in 0..k {
                        let sc = hsum1_sse(partial12(qa8, qa4, kb_ptr));
                        *sc_ptr.add(b) = sc;
                        if sc > mx {
                            mx = sc;
                        }
                        kb_ptr = kb_ptr.add(144);
                    }
                    let _ = softmax_inplace_avx2(&mut scores_heap[..k], k, mx);
                    accum_v12_avx2(sc_ptr, k, vb_base, out_ptr.add((cs + a) * D_MODEL + q_off));
                }
            }
        }
    }

    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn weighted_pool48_avx2(
        h_cur: &[f32],
        p_rank: &[f32],
        cs: usize,
        ce: usize,
        hw_dst: &mut [f32],
    ) {
        let mut h0 = _mm256_setzero_ps();
        let mut h1 = _mm256_setzero_ps();
        let mut h2 = _mm256_setzero_ps();
        let mut h3 = _mm256_setzero_ps();
        let mut h4 = _mm256_setzero_ps();
        let mut h5 = _mm256_setzero_ps();
        let mut ptr = h_cur.as_ptr().add(cs * D_MODEL);
        let p_ptr = p_rank.as_ptr();
        for c in cs..ce {
            let vp = _mm256_broadcast_ss(&*p_ptr.add(c));
            h0 = _mm256_fmadd_ps(vp, _mm256_loadu_ps(ptr), h0);
            h1 = _mm256_fmadd_ps(vp, _mm256_loadu_ps(ptr.add(8)), h1);
            h2 = _mm256_fmadd_ps(vp, _mm256_loadu_ps(ptr.add(16)), h2);
            h3 = _mm256_fmadd_ps(vp, _mm256_loadu_ps(ptr.add(24)), h3);
            h4 = _mm256_fmadd_ps(vp, _mm256_loadu_ps(ptr.add(32)), h4);
            h5 = _mm256_fmadd_ps(vp, _mm256_loadu_ps(ptr.add(40)), h5);
            ptr = ptr.add(D_MODEL);
        }
        let dst = hw_dst.as_mut_ptr();
        _mm256_storeu_ps(dst, h0);
        _mm256_storeu_ps(dst.add(8), h1);
        _mm256_storeu_ps(dst.add(16), h2);
        _mm256_storeu_ps(dst.add(24), h3);
        _mm256_storeu_ps(dst.add(32), h4);
        _mm256_storeu_ps(dst.add(40), h5);
    }
}

// ---------------------------------------------------------------------------
// Unified Dispatch Wrappers & L1-Tiled SetAttentionBlock
// ---------------------------------------------------------------------------

#[inline]
fn run_linear(
    avx: bool,
    x: &[f32],
    rows: usize,
    w: &PackedLinear,
    y: &mut [f32],
    accumulate: bool,
    apply_silu: bool,
) {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    if avx {
        unsafe { avx2::linear_avx2(x, rows, w, y, accumulate, apply_silu) };
        return;
    }
    let _ = avx;
    linear_scalar(x, rows, w, y, accumulate, apply_silu);
}

#[inline]
fn run_layernorm(
    avx: bool,
    x: &[f32],
    rows: usize,
    ln: &LayerNorm,
    y: &mut [f32],
    apply_silu: bool,
    add_res: Option<&[f32]>,
) {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    if avx {
        unsafe { avx2::layernorm_avx2(x, rows, ln, y, apply_silu, add_res) };
        return;
    }
    let _ = avx;
    layernorm_scalar(x, rows, ln, y, apply_silu, add_res);
}

#[inline]
fn run_f32_head(avx: bool, x: &[f32], rows: usize, head: &F32Head, y: &mut [f32], accumulate: bool) {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    if avx {
        unsafe { avx2::f32_head_avx2(x, rows, head, y, accumulate) };
        return;
    }
    let _ = avx;
    f32_head_scalar(x, rows, head, y, accumulate);
}

#[inline]
fn run_set_attention(avx: bool, qkv: &[f32], slot_ranges: &[(usize, usize)], out: &mut [f32]) {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    if avx {
        unsafe { avx2::set_attention_avx2(qkv, slot_ranges, out) };
        return;
    }
    let _ = avx;
    set_attention_scalar(qkv, slot_ranges, out);
}

/// Cache-tiled `SetAttentionBlock` (`BLOCK_TILE_ROWS = 96` slot-aligned chunks):
/// keeps `qkv`/`ff_mid` L2-resident across all Rayon threads while preserving full `6x16` GEMM utilization.
fn run_set_attn_block<const PROFILED: bool>(
    avx: bool,
    blk: &SetAttnWeights,
    h: &mut [f32],
    slot_ranges: &[(usize, usize)],
    chunk_ranges: &mut Vec<(usize, usize)>,
    ln_tmp: &mut Vec<f32>,
    qkv: &mut Vec<f32>,
    attn_out: &mut Vec<f32>,
    ff_mid: &mut Vec<f32>,
    mut prof_gemm_attn: Option<(&mut f64, &mut f64)>,
) {
    let n_slots = slot_ranges.len();
    let mut s_idx = 0usize;
    while s_idx < n_slots {
        let chunk_cs = slot_ranges[s_idx].0;
        let mut chunk_ce = chunk_cs;
        chunk_ranges.clear();
        while s_idx < n_slots {
            let (cs, ce) = slot_ranges[s_idx];
            let k = ce - cs;
            if chunk_ce > chunk_cs && (chunk_ce - chunk_cs) + k > BLOCK_TILE_ROWS + 16 {
                break;
            }
            chunk_ranges.push((cs - chunk_cs, ce - chunk_cs));
            chunk_ce = ce;
            s_idx += 1;
            if chunk_ce - chunk_cs >= BLOCK_TILE_ROWS {
                break;
            }
        }
        let cm = chunk_ce - chunk_cs;
        if cm == 0 {
            continue;
        }
        if ln_tmp.len() < cm * D_MODEL { ln_tmp.resize(cm * D_MODEL, 0.0); }
        if qkv.len() < cm * 3 * D_MODEL { qkv.resize(cm * 3 * D_MODEL, 0.0); }
        if attn_out.len() < cm * D_MODEL { attn_out.resize(cm * D_MODEL, 0.0); }
        if ff_mid.len() < cm * 2 * D_MODEL { ff_mid.resize(cm * 2 * D_MODEL, 0.0); }

        let hc = &mut h[chunk_cs * D_MODEL..chunk_ce * D_MODEL];
        let lnt = &mut ln_tmp[..cm * D_MODEL];
        let qkvt = &mut qkv[..cm * 3 * D_MODEL];
        let attnt = &mut attn_out[..cm * D_MODEL];
        let fft = &mut ff_mid[..cm * 2 * D_MODEL];

        if PROFILED {
            if let Some((ref mut tg, ref mut ta)) = prof_gemm_attn {
                let t0 = std::time::Instant::now();
                run_layernorm(avx, hc, cm, &blk.ln1, lnt, false, None);
                run_linear(avx, lnt, cm, &blk.qkv, qkvt, false, false);
                **tg += t0.elapsed().as_secs_f64();

                let t1 = std::time::Instant::now();
                run_set_attention(avx, qkvt, chunk_ranges, attnt);
                **ta += t1.elapsed().as_secs_f64();

                let t2 = std::time::Instant::now();
                run_linear(avx, attnt, cm, &blk.proj, hc, true, false);
                run_layernorm(avx, hc, cm, &blk.ln2, lnt, false, None);
                run_linear(avx, lnt, cm, &blk.ff1, fft, false, true);
                run_linear(avx, fft, cm, &blk.ff2, hc, true, false);
                **tg += t2.elapsed().as_secs_f64();
            }
        } else {
            run_layernorm(avx, hc, cm, &blk.ln1, lnt, false, None);
            run_linear(avx, lnt, cm, &blk.qkv, qkvt, false, false);
            run_set_attention(avx, qkvt, chunk_ranges, attnt);
            run_linear(avx, attnt, cm, &blk.proj, hc, true, false);
            run_layernorm(avx, hc, cm, &blk.ln2, lnt, false, None);
            run_linear(avx, lnt, cm, &blk.ff1, fft, false, true);
            run_linear(avx, fft, cm, &blk.ff2, hc, true, false);
        }
    }
}

// ---------------------------------------------------------------------------
// Multiplicity-Pruned Document-Graph Indexing, LOO Pooling & Forward Pass
// ---------------------------------------------------------------------------

/// Build compact dense pair indices ONCE per document using flat `Vec<u32>` counters for
/// dense IDs (`sent_id`, `para_id`, `term_id`), skipping hash interning for singleton buckets.
fn precompute_graph_indices(doc: &ResidualDoc, m: usize, scratch: &mut ResKernelScratch) {
    let mut max_sent = doc.n_sents as usize;
    let mut max_para = doc.n_paras as usize;
    let mut max_term = doc.n_terms as usize;
    for s in &doc.slots {
        max_sent = max_sent.max(s.sent_id as usize + 1);
        max_para = max_para.max(s.para_id as usize + 1);
        max_term = max_term.max(s.term_id as usize + 1);
    }
    scratch.sent_cnt_vec.clear();
    scratch.sent_cnt_vec.resize(max_sent.max(1), 0);
    scratch.para_cnt_vec.clear();
    scratch.para_cnt_vec.resize(max_para.max(1) + 1, 0);
    scratch.term_cnt_vec.clear();
    scratch.term_cnt_vec.resize(max_term.max(1), 0);
    scratch.para_id_map.clear();
    scratch.para_id_map.resize(max_para.max(1), u32::MAX);
    scratch.term_id_map.clear();
    scratch.term_id_map.resize(max_term.max(1), 0);

    clear_fx_map(&mut scratch.note_cnt_map);
    clear_fx_map(&mut scratch.quote_cnt_map);
    clear_fx_map(&mut scratch.run_cnt_map);

    clear_fx_map(&mut scratch.sent_map);
    clear_fx_map(&mut scratch.para_map);
    clear_fx_map(&mut scratch.note_map);
    clear_fx_map(&mut scratch.quote_map);
    clear_fx_map(&mut scratch.term_map);
    clear_fx_map(&mut scratch.run_map);

    let n = doc.slots.len();
    scratch.para_dense.clear();
    scratch.para_dense.resize(n, 0);
    scratch.term_dense.clear();
    scratch.term_dense.resize(n, 0);
    scratch.g_idx.clear();
    scratch.g_idx.resize(m, [0u32; 8]);

    let (mut n_pd, mut n_td) = (0u32, 1u32);
    for (i, slot) in doc.slots.iter().enumerate() {
        let (cs, ce) = scratch.slot_ranges[i];
        if cs == ce {
            continue;
        }
        let sid = slot.sent_id as usize;
        let pid = slot.para_id as usize;
        let tid = slot.term_id as usize;
        scratch.sent_cnt_vec[sid] += 1;
        scratch.para_cnt_vec[pid] += 1;
        if tid > 0 {
            scratch.term_cnt_vec[tid] += 1;
            let mut td = scratch.term_id_map[tid];
            if td == 0 {
                td = n_td;
                n_td += 1;
                scratch.term_id_map[tid] = td;
            }
            scratch.term_dense[i] = td;
        }
        let mut pd = scratch.para_id_map[pid];
        if pd == u32::MAX {
            pd = n_pd;
            n_pd += 1;
            scratch.para_id_map[pid] = pd;
        }
        scratch.para_dense[i] = pd;

        if slot.note_id >= 0 {
            *scratch.note_cnt_map.entry(slot.note_id as u32).or_insert(0) += 1;
        }
        if slot.quote_id >= 0 {
            *scratch.quote_cnt_map.entry(slot.quote_id as u32).or_insert(0) += 1;
        }
        if slot.pin_run_id > 0 {
            *scratch.run_cnt_map.entry(slot.pin_run_id).or_insert(0) += 1;
        }
    }

    let (mut n_sent, mut n_para, mut n_note, mut n_quote, mut n_term, mut n_run) =
        (1u32, 1u32, 1u32, 1u32, 1u32, 1u32);

    #[inline(always)]
    fn intern(map: &mut FxMap<u64, u32>, counter: &mut u32, key: u64) -> u32 {
        *map.entry(key).or_insert_with(|| {
            let id = *counter;
            *counter += 1;
            id
        })
    }

    for (i, slot) in doc.slots.iter().enumerate() {
        let (cs, ce) = scratch.slot_ranges[i];
        if cs == ce {
            continue;
        }
        let pid = slot.para_id as usize;
        let act_sent = scratch.sent_cnt_vec[slot.sent_id as usize] > 1;
        let act_para = scratch.para_cnt_vec[pid] > 1 || scratch.para_cnt_vec[pid + 1] > 0;
        let act_note = slot.note_id >= 0
            && (scratch.note_cnt_map.get(&(slot.note_id as u32)).copied().unwrap_or(0) > 1
                || scratch.note_cnt_map.contains_key(&((slot.note_id as u32) + 1)));
        let act_quote = slot.quote_id >= 0
            && scratch.quote_cnt_map.get(&(slot.quote_id as u32)).copied().unwrap_or(0) > 1;
        let act_term = slot.term_id > 0 && scratch.term_cnt_vec[slot.term_id as usize] > 1;
        let act_run = slot.pin_run_id > 0
            && scratch.run_cnt_map.get(&slot.pin_run_id).copied().unwrap_or(0) > 1;

        if !(act_sent || act_para || act_note || act_quote || act_term || act_run) {
            continue;
        }

        for (j, cand) in slot.cands.iter().enumerate() {
            let c = cs + j;
            let aid = cand.auth_id;
            let gi = &mut scratch.g_idx[c];
            if act_sent {
                gi[0] = intern(&mut scratch.sent_map, &mut n_sent, pack_pair(slot.sent_id, aid));
            }
            if act_para {
                gi[1] = intern(&mut scratch.para_map, &mut n_para, pack_pair(slot.para_id, aid));
            }
            if act_note {
                gi[3] = intern(&mut scratch.note_map, &mut n_note, pack_pair(slot.note_id as u32, aid));
            }
            if act_quote {
                gi[5] = intern(&mut scratch.quote_map, &mut n_quote, pack_pair(slot.quote_id as u32, aid));
            }
            if act_term {
                gi[6] = intern(&mut scratch.term_map, &mut n_term, pack_pair(slot.term_id, aid));
            }
            if act_run {
                gi[7] = intern(&mut scratch.run_map, &mut n_run, pack_pair(slot.pin_run_id, aid));
            }
        }
    }

    for (i, slot) in doc.slots.iter().enumerate() {
        let (cs, ce) = scratch.slot_ranges[i];
        if cs == ce {
            continue;
        }
        let check_pp = slot.para_id > 0 && scratch.para_cnt_vec[slot.para_id as usize - 1] > 0;
        let check_np = slot.note_id >= 1 && scratch.note_cnt_map.contains_key(&((slot.note_id - 1) as u32));
        if !check_pp && !check_np {
            continue;
        }
        for (j, cand) in slot.cands.iter().enumerate() {
            let c = cs + j;
            let aid = cand.auth_id;
            if check_pp {
                if let Some(&idx) = scratch.para_map.get(&pack_pair(slot.para_id - 1, aid)) {
                    scratch.g_idx[c][2] = idx;
                }
            }
            if check_np {
                if let Some(&idx) = scratch.note_map.get(&pack_pair((slot.note_id - 1) as u32, aid)) {
                    scratch.g_idx[c][4] = idx;
                }
            }
        }
    }

    scratch.g_n_pairs = [
        n_sent as usize,
        n_para as usize,
        n_note as usize,
        n_quote as usize,
        n_term as usize,
        n_run as usize,
    ];
    scratch.n_paras_dense = (n_pd as usize).max(1);
    scratch.n_terms_dense = n_td as usize;
}

fn build_graph_cand_feats(doc: &ResidualDoc, scratch: &mut ResKernelScratch) {
    let [n_sent, n_para, n_note, n_quote, n_term, n_run] = scratch.g_n_pairs;
    let n_auths = (doc.n_auths as usize).max(1);

    scratch.t_sent.clear();
    scratch.t_sent.resize(n_sent, 0.0);
    scratch.t_para.clear();
    scratch.t_para.resize(n_para, 0.0);
    scratch.t_note.clear();
    scratch.t_note.resize(n_note, 0.0);
    scratch.t_quote.clear();
    scratch.t_quote.resize(n_quote, 0.0);
    scratch.t_term.clear();
    scratch.t_term.resize(n_term, 0.0);
    scratch.t_run.clear();
    scratch.t_run.resize(n_run, 0.0);
    scratch.doc_tot.clear();
    scratch.doc_tot.resize(n_auths, 0.0);
    scratch.para_slot_tot.clear();
    scratch.para_slot_tot.resize(scratch.n_paras_dense, 0.0);

    for (i, slot) in doc.slots.iter().enumerate() {
        let (cs, ce) = scratch.slot_ranges[i];
        if cs == ce {
            continue;
        }
        let pg = scratch.p_g[i];
        scratch.para_slot_tot[scratch.para_dense[i] as usize] += pg;
        for (j, cand) in slot.cands.iter().enumerate() {
            let c = cs + j;
            let pj = pg * scratch.p_rank[c];
            scratch.p_joint[c] = pj;
            let aid = cand.auth_id as usize;
            if aid < n_auths {
                scratch.doc_tot[aid] += pj;
            }
            let gi = scratch.g_idx[c];
            if gi[0] != 0 { scratch.t_sent[gi[0] as usize] += pj; }
            if gi[1] != 0 { scratch.t_para[gi[1] as usize] += pj; }
            if gi[3] != 0 { scratch.t_note[gi[3] as usize] += pj; }
            if gi[5] != 0 { scratch.t_quote[gi[5] as usize] += pj; }
            if gi[6] != 0 { scratch.t_term[gi[6] as usize] += pj; }
            if gi[7] != 0 { scratch.t_run[gi[7] as usize] += pj; }
        }
    }

    for (i, slot) in doc.slots.iter().enumerate() {
        let (cs, ce) = scratch.slot_ranges[i];
        if cs == ce {
            continue;
        }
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
            out[0] = fast_ln1p(g_sent);
            out[1] = fast_ln1p(g_para);
            out[2] = fast_ln1p(g_prevp);
            out[3] = fast_ln1p(g_note);
            out[4] = fast_ln1p(g_pnote);
            out[5] = fast_ln1p(g_quote);
            out[6] = fast_ln1p(g_term);
            out[7] = fast_ln1p(g_run);
            out[8] = fast_ln1p(g_doc) * 0.25;
            out[9] = fast_ln1p(para_other);
        }
    }
}

fn compute_1d_loo_means(doc: &ResidualDoc, scratch: &mut ResKernelScratch) {
    scratch.para_slot_tot.clear();
    scratch.para_slot_tot.resize(scratch.n_paras_dense, 0.0);
    scratch.para_cnt.clear();
    scratch.para_cnt.resize(scratch.n_paras_dense, 0);
    scratch.term_slot_tot.clear();
    scratch.term_slot_tot.resize(scratch.n_terms_dense, 0.0);
    scratch.term_cnt.clear();
    scratch.term_cnt.resize(scratch.n_terms_dense, 0);

    for i in 0..doc.slots.len() {
        if scratch.slot_ranges[i].0 == scratch.slot_ranges[i].1 {
            continue;
        }
        let pg = scratch.p_g[i];
        let pd = scratch.para_dense[i] as usize;
        scratch.para_slot_tot[pd] += pg;
        scratch.para_cnt[pd] += 1;
        let td = scratch.term_dense[i] as usize;
        if td > 0 {
            scratch.term_slot_tot[td] += pg;
            scratch.term_cnt[td] += 1;
        }
    }
    for i in 0..doc.slots.len() {
        if scratch.slot_ranges[i].0 == scratch.slot_ranges[i].1 {
            scratch.g_para_loo[i] = 0.0;
            scratch.g_term_loo[i] = 0.0;
            continue;
        }
        let pg = scratch.p_g[i];
        let pd = scratch.para_dense[i] as usize;
        scratch.g_para_loo[i] =
            (scratch.para_slot_tot[pd] - pg).max(0.0) / (scratch.para_cnt[pd].saturating_sub(1).max(1) as f32);
        let td = scratch.term_dense[i] as usize;
        if td > 0 {
            scratch.g_term_loo[i] =
                (scratch.term_slot_tot[td] - pg).max(0.0) / (scratch.term_cnt[td].saturating_sub(1).max(1) as f32);
        } else {
            scratch.g_term_loo[i] = 0.0;
        }
    }
}

fn pool_rank_and_summary(
    avx: bool,
    weights: &CiteResWeights,
    slots: &[ResidualSlot],
    slot_ranges: &[(usize, usize)],
    sr: &[f32],
    h_cur: &[f32],
    g_in: Option<&[f32]>,
    p_rank: &mut [f32],
    h_win: &mut [f32],
    summ: &mut [f32],
) {
    for (i, slot) in slots.iter().enumerate() {
        let (cs, ce) = slot_ranges[i];
        let k = ce - cs;
        let sr_out = &mut summ[i * 20..(i + 1) * 20];
        if k == 0 {
            h_win[i * D_MODEL..(i + 1) * D_MODEL].fill(0.0);
            sr_out.fill(0.0);
            continue;
        }

        if k == 1 {
            p_rank[cs] = 1.0;
            h_win[i * D_MODEL..(i + 1) * D_MODEL]
                .copy_from_slice(&h_cur[cs * D_MODEL..(cs + 1) * D_MODEL]);
            sr_out[0] = core::f32::consts::LN_2 / 3.0;
            sr_out[1] = 1.0;
            sr_out[2] = 1.0;
            sr_out[3] = 1.0;
            sr_out[4] = 0.0;
            let feats = &slot.cands[0].feats;
            for (u, &col) in weights.xc_sel_cols.iter().enumerate() {
                sr_out[5 + u] = feats[col];
            }
            if let Some(gp) = g_in {
                let gr = &gp[cs * 10..cs * 10 + 10];
                sr_out[18] = (gr[6] + gr[7]).clamp(0.0, 4.0) * 0.25;
                sr_out[19] = (gr[1] + gr[8]).clamp(0.0, 4.0) * 0.25;
            } else {
                sr_out[18] = 0.0;
                sr_out[19] = 0.0;
            }
            continue;
        }

        // Exact softmax-identity entropy: H(p) = ln(denom) - sum_j p_j * (sr_j - mx)
        // Requires only ONE `ln()` per slot instead of `k` libm `logf()` calls!
        let (p_top1, margin, ent) = if k == 2 {
            let diff = sr[cs] - sr[cs + 1];
            let ad = diff.abs();
            let e_neg = (-ad).exp();
            let denom = 1.0 + e_neg;
            let p_hi = 1.0 / denom;
            let p_lo = 1.0 - p_hi;
            if diff >= 0.0 {
                p_rank[cs] = p_hi;
                p_rank[cs + 1] = p_lo;
            } else {
                p_rank[cs] = p_lo;
                p_rank[cs + 1] = p_hi;
            }
            // Exact binary entropy: ln(1 + exp(-|d|)) + p_lo * |d| (clamped to match p.max(1e-7))
            let ent2 = if p_lo >= 1e-7 {
                denom.ln() + p_lo * ad
            } else {
                -(p_hi.max(1e-7).ln() * p_hi + p_lo.max(1e-7).ln() * p_lo)
            };
            (p_hi, p_hi - p_lo, ent2.max(0.0))
        } else {
            let mut mx = f32::NEG_INFINITY;
            for c in cs..ce {
                let v = sr[c];
                p_rank[c] = v;
                if v > mx {
                    mx = v;
                }
            }
            let denom: f32 = {
                #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
                {
                    if avx {
                        unsafe { avx2::softmax_inplace_avx2(&mut p_rank[cs..ce], k, mx) }
                    } else {
                        let mut d = 0.0f32;
                        for c in cs..ce {
                            let e = (p_rank[c] - mx).exp();
                            p_rank[c] = e;
                            d += e;
                        }
                        let inv_d = 1.0 / d;
                        for c in cs..ce {
                            p_rank[c] *= inv_d;
                        }
                        d
                    }
                }
                #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
                {
                    let _ = avx;
                    let mut d = 0.0f32;
                    for c in cs..ce {
                        let e = (p_rank[c] - mx).exp();
                        p_rank[c] = e;
                        d += e;
                    }
                    let inv_d = 1.0 / d;
                    for c in cs..ce {
                        p_rank[c] *= inv_d;
                    }
                    d
                }
            };
            let (mut top1, mut top2, mut exp_shifted) = (0.0f32, 0.0f32, 0.0f32);
            for c in cs..ce {
                let p = p_rank[c];
                if p >= top1 {
                    top2 = top1;
                    top1 = p;
                } else if p > top2 {
                    top2 = p;
                }
                exp_shifted += p * (sr[c] - mx);
            }
            let h_val = (denom.ln() - exp_shifted).max(0.0);
            (top1, top1 - top2, h_val)
        };

        let hw = &mut h_win[i * D_MODEL..(i + 1) * D_MODEL];
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        if avx {
            unsafe { avx2::weighted_pool48_avx2(h_cur, p_rank, cs, ce, hw) };
        } else {
            hw.fill(0.0);
            for c in cs..ce {
                let p = p_rank[c];
                let hc = &h_cur[c * D_MODEL..(c + 1) * D_MODEL];
                for d in 0..D_MODEL {
                    hw[d] += p * hc[d];
                }
            }
        }
        #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
        {
            hw.fill(0.0);
            for c in cs..ce {
                let p = p_rank[c];
                let hc = &h_cur[c * D_MODEL..(c + 1) * D_MODEL];
                for d in 0..D_MODEL {
                    hw[d] += p * hc[d];
                }
            }
        }

        let mut w_xc = [0.0f32; XC_SEL_LEN];
        let mut w_gc = [0.0f32; 2];
        for (j, cand) in slot.cands.iter().enumerate() {
            let c = cs + j;
            let p = p_rank[c];
            for (u, &col) in weights.xc_sel_cols.iter().enumerate() {
                w_xc[u] += p * cand.feats[col];
            }
            if let Some(gp) = g_in {
                let gr = &gp[c * 10..c * 10 + 10];
                w_gc[0] += p * (gr[6] + gr[7]);
                w_gc[1] += p * (gr[1] + gr[8]);
            }
        }

        let kf = k as f32;
        sr_out[0] = kf.ln_1p() / 3.0;
        sr_out[1] = 0.0;
        sr_out[2] = p_top1;
        sr_out[3] = margin;
        sr_out[4] = ent / (kf + 1.0).ln();
        sr_out[5..18].copy_from_slice(&w_xc);
        sr_out[18] = w_gc[0].clamp(0.0, 4.0) * 0.25;
        sr_out[19] = w_gc[1].clamp(0.0, 4.0) * 0.25;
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
                } else {
                    $body
                }
            } else {
                $body
            }
        }};
    }

    scratch.preds.clear();
    let n = doc.slots.len();
    if n == 0 {
        return &scratch.preds;
    }

    scratch.slot_ranges.clear();
    scratch.slot_ranges.reserve(n);
    let mut m = 0usize;
    for s in &doc.slots {
        let cs = m;
        m += s.cands.len();
        scratch.slot_ranges.push((cs, m));
    }
    if m == 0 {
        return &scratch.preds;
    }

    let avx = use_avx2(mode);

    // Resize reusable buffers cleanly
    scratch.id_e.resize(n * 10, 0.0);
    scratch.m_in.resize(n * 42, 0.0);
    scratch.hm.resize(n * D_MODEL, 0.0);
    scratch.hm_tmp.resize(n * D_MODEL, 0.0);
    scratch.xc_tile.resize(m * RESIDUAL_C_FEATS, 0.0);
    scratch.ln_tmp.resize(m * D_MODEL, 0.0);
    scratch.h1.resize(m * D_MODEL, 0.0);
    scratch.h_cur.resize(m * D_MODEL, 0.0);
    scratch.g_in.resize(m * 10, 0.0);
    scratch.s1.resize(m, 0.0);
    scratch.sr.resize(m, 0.0);
    scratch.p_rank.resize(m, 0.0);
    scratch.p_joint.resize(m, 0.0);
    scratch.p_g.resize(n, 0.0);
    scratch.z_g.resize(n, 0.0);
    scratch.h_win.resize(n * D_MODEL, 0.0);
    scratch.summ.resize(n * 20, 0.0);
    scratch.gate_in.resize(n * 128, 0.0);
    scratch.gate_h.resize(n * GATE_HIDDEN, 0.0);
    scratch.gate_ln_out.resize(n * GATE_HIDDEN, 0.0);
    scratch.g_term_loo.resize(n, 0.0);
    scratch.g_para_loo.resize(n, 0.0);

    // 1+2. Pack slot embeddings + xm & run m_enc
    tick!(m_enc, {
        for (i, s) in doc.slots.iter().enumerate() {
            let ke = &weights.kind_emb[(s.kind as usize).min(2)];
            let fe = &weights.form_emb[(s.form_bucket as usize).min(8)];
            let id = &mut scratch.id_e[i * 10..(i + 1) * 10];
            id[0..4].copy_from_slice(ke);
            id[4..10].copy_from_slice(fe);

            let mi = &mut scratch.m_in[i * 42..(i + 1) * 42];
            mi[0..RESIDUAL_M_FEATS].copy_from_slice(&s.feats);
            mi[RESIDUAL_M_FEATS..42].copy_from_slice(id);
        }
        run_linear(avx, &scratch.m_in, n, &weights.m_enc_0, &mut scratch.hm_tmp, false, false);
        run_layernorm(avx, &scratch.hm_tmp, n, &weights.m_enc_ln0, &mut scratch.hm, true, None);
        run_linear(avx, &scratch.hm, n, &weights.m_enc_1, &mut scratch.hm_tmp, false, false);
        run_layernorm(avx, &scratch.hm_tmp, n, &weights.m_enc_ln1, &mut scratch.hm, true, None);
    });

    // 3. Algebraic split c_enc: `W_hm @ hm + bias` once per slot, then `W_xc @ xc` (40 cols) + LN+SiLU!
    tick!(c_enc, {
        run_linear(avx, &scratch.hm, n, &weights.c_enc_hm, &mut scratch.hm_tmp, false, false);
        for (i, s) in doc.slots.iter().enumerate() {
            let (cs, _) = scratch.slot_ranges[i];
            let hm_proj = &scratch.hm_tmp[i * D_MODEL..(i + 1) * D_MODEL];
            for (j, cand) in s.cands.iter().enumerate() {
                let c = cs + j;
                scratch.xc_tile[c * RESIDUAL_C_FEATS..(c + 1) * RESIDUAL_C_FEATS]
                    .copy_from_slice(&cand.feats);
                scratch.ln_tmp[c * D_MODEL..(c + 1) * D_MODEL].copy_from_slice(hm_proj);
            }
        }
        run_linear(avx, &scratch.xc_tile, m, &weights.c_enc_xc, &mut scratch.ln_tmp, true, false);
        run_layernorm(avx, &scratch.ln_tmp, m, &weights.c_enc_ln0, &mut scratch.h1, true, None);
    });

    // 4. block1 (L2-tiled across 96-row slot chunks)
    run_set_attn_block::<PROFILED>(
        avx,
        &weights.block1,
        &mut scratch.h1,
        &scratch.slot_ranges,
        &mut scratch.chunk_ranges,
        &mut scratch.ln_tmp,
        &mut scratch.qkv,
        &mut scratch.attn_out,
        &mut scratch.ff_mid,
        prof.as_deref_mut().map(|p| (&mut p.b1_gemm, &mut p.b1_attn)),
    );

    // 5. rank_head1 + initial pool + gate_pre
    tick!(pool_init, {
        run_f32_head(avx, &scratch.h1, m, &weights.rank_head1, &mut scratch.s1, false);
        scratch.sr.copy_from_slice(&scratch.s1);
        pool_rank_and_summary(
            avx,
            weights,
            &doc.slots,
            &scratch.slot_ranges,
            &scratch.s1,
            &scratch.h1,
            None,
            &mut scratch.p_rank,
            &mut scratch.h_win,
            &mut scratch.summ,
        );
        for i in 0..n {
            let gi = &mut scratch.gate_in[i * 128..(i + 1) * 128];
            gi[0..48].copy_from_slice(&scratch.hm[i * 48..(i + 1) * 48]);
            gi[48..96].copy_from_slice(&scratch.h_win[i * 48..(i + 1) * 48]);
            gi[96..116].copy_from_slice(&scratch.summ[i * 20..(i + 1) * 20]);
            gi[116..126].copy_from_slice(&scratch.id_e[i * 10..(i + 1) * 10]);
            gi[126] = 0.0;
            gi[127] = 0.0;
        }
        run_f32_head(avx, &scratch.gate_in, n, &weights.gate_pre, &mut scratch.z_g, false);
        for (i, s) in doc.slots.iter().enumerate() {
            scratch.p_g[i] = if s.kind == SlotKind::P1Verify { 1.0 } else { sigmoid(scratch.z_g[i]) };
        }
    });

    // Precompute multiplicity-pruned flat dense document-graph indices ONCE for both hops
    tick!(graph_loo, {
        precompute_graph_indices(doc, m, scratch);
    });

    // 6. 2-hop document-graph refinement
    for _ in 0..HOPS {
        tick!(graph_loo, {
            build_graph_cand_feats(doc, scratch);
        });
        tick!(g_proj, {
            run_linear(avx, &scratch.g_in, m, &weights.g_proj_0, &mut scratch.ln_tmp, false, false);
            run_layernorm(
                avx,
                &scratch.ln_tmp,
                m,
                &weights.g_proj_ln,
                &mut scratch.h_cur,
                true,
                Some(&scratch.h1),
            );
        });
        run_set_attn_block::<PROFILED>(
            avx,
            &weights.block2,
            &mut scratch.h_cur,
            &scratch.slot_ranges,
            &mut scratch.chunk_ranges,
            &mut scratch.ln_tmp,
            &mut scratch.qkv,
            &mut scratch.attn_out,
            &mut scratch.ff_mid,
            prof.as_deref_mut().map(|p| (&mut p.b2_gemm, &mut p.b2_attn)),
        );
        tick!(pool_gate, {
            scratch.sr.copy_from_slice(&scratch.s1);
            run_f32_head(avx, &scratch.h_cur, m, &weights.rank_head2, &mut scratch.sr, true);

            pool_rank_and_summary(
                avx,
                weights,
                &doc.slots,
                &scratch.slot_ranges,
                &scratch.sr,
                &scratch.h_cur,
                Some(&scratch.g_in),
                &mut scratch.p_rank,
                &mut scratch.h_win,
                &mut scratch.summ,
            );
            compute_1d_loo_means(doc, scratch);
            for i in 0..n {
                let gi = &mut scratch.gate_in[i * 128..(i + 1) * 128];
                gi[0..48].copy_from_slice(&scratch.hm[i * 48..(i + 1) * 48]);
                gi[48..96].copy_from_slice(&scratch.h_win[i * 48..(i + 1) * 48]);
                gi[96..116].copy_from_slice(&scratch.summ[i * 20..(i + 1) * 20]);
                gi[116] = scratch.g_term_loo[i];
                gi[117] = scratch.g_para_loo[i];
                gi[118..128].copy_from_slice(&scratch.id_e[i * 10..(i + 1) * 10]);
            }
            run_linear(avx, &scratch.gate_in, n, &weights.gate_mlp_0, &mut scratch.gate_h, false, false);
            run_layernorm(
                avx,
                &scratch.gate_h,
                n,
                &weights.gate_mlp_ln,
                &mut scratch.gate_ln_out,
                true,
                None,
            );
            run_f32_head(avx, &scratch.gate_ln_out, n, &weights.gate_mlp_out, &mut scratch.z_g, false);
            for (i, s) in doc.slots.iter().enumerate() {
                scratch.p_g[i] = if s.kind == SlotKind::P1Verify { 1.0 } else { sigmoid(scratch.z_g[i]) };
            }
        });
    }

    // 7. Calibrated per-slot probabilities & margins
    scratch.preds.reserve(n);
    for (i, s) in doc.slots.iter().enumerate() {
        let (cs, ce) = scratch.slot_ranges[i];
        let k = ce - cs;
        if k == 0 {
            scratch.preds.push(SlotPrediction {
                slot_id: s.slot_id,
                best_cand: None,
                p_best: 0.0,
                margin: 0.0,
                z_gate: scratch.z_g[i],
            });
            continue;
        }
        let knd = (s.kind as usize).min(2);
        let fb = (s.form_bucket as usize).min(8);
        let temp = weights.temp_k[knd];
        let (best_j, p1, margin) = if k == 1 {
            (0u16, 1.0f32, 1.0f32)
        } else if k == 2 {
            let inv_t = 1.0 / temp;
            let p0 = sigmoid((scratch.sr[cs] - scratch.sr[cs + 1]) * inv_t);
            let p1v = 1.0 - p0;
            if p0 >= p1v {
                (0u16, p0, p0 - p1v)
            } else {
                (1u16, p1v, p1v - p0)
            }
        } else {
            let inv_t = 1.0 / temp;
            let mut mx = f32::NEG_INFINITY;
            for c in cs..ce {
                let v = scratch.sr[c] * inv_t;
                scratch.p_rank[c] = v;
                if v > mx {
                    mx = v;
                }
            }
            #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
            if avx {
                let _ = unsafe { avx2::softmax_inplace_avx2(&mut scratch.p_rank[cs..ce], k, mx) };
            } else {
                let mut denom = 0.0f32;
                for c in cs..ce {
                    let e = (scratch.p_rank[c] - mx).exp();
                    scratch.p_rank[c] = e;
                    denom += e;
                }
                let inv_den = 1.0 / denom;
                for c in cs..ce {
                    scratch.p_rank[c] *= inv_den;
                }
            }
            #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
            {
                let mut denom = 0.0f32;
                for c in cs..ce {
                    let e = (scratch.p_rank[c] - mx).exp();
                    scratch.p_rank[c] = e;
                    denom += e;
                }
                let inv_den = 1.0 / denom;
                for c in cs..ce {
                    scratch.p_rank[c] *= inv_den;
                }
            }
            let (mut top1, mut top2, mut best_idx) = (-1.0f32, 0.0f32, 0usize);
            for j in 0..k {
                let p = scratch.p_rank[cs + j];
                if p > top1 {
                    top2 = top1.max(0.0);
                    top1 = p;
                    best_idx = j;
                } else if p > top2 {
                    top2 = p;
                }
            }
            (best_idx as u16, top1, top1 - top2)
        };
        let p_best = if knd == 2 {
            p1
        } else {
            let [a, b] = weights.gate_kf[knd][fb];
            sigmoid(a * scratch.z_g[i] + b) * p1
        };
        scratch.preds.push(SlotPrediction {
            slot_id: s.slot_id,
            best_cand: Some(best_j),
            p_best,
            margin,
            z_gate: scratch.z_g[i],
        });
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
    if rdoc.slots.is_empty() || preds.is_empty() {
        return;
    }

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
                if cand.is_p1_target {
                    continue;
                }
                let Some(sw) = th.verify_switch_min_p else { continue };
                sw
            }
        };
        if pred.p_best < threshold {
            continue;
        }

        let (ant_out, ant_raw, sp) = match cand.target {
            ResidualTarget::Cite(cid) => {
                let raw = out_to_pos.get(&cid).map(|&p| scratch.resolved[p].raw_index);
                (Some(CiteId(cid)), raw, None)
            }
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
                *res_slot = ResolutionSlot {
                    antecedent: ant_raw,
                    source_part: sp,
                    target_part: sp,
                    reason,
                };
            }
        } else {
            let (sb, eb) = (slot.span.start, slot.span.end);
            if used_spans.iter().any(|&(a, b)| a < eb && sb < b) {
                continue;
            }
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
                span: slot.span,
                full_span: slot.span,
                style: None,
                signal: None,
                kind: cite_kind,
                year_num: None,
                pins_start: scratch.parsed.pins.len() as u32,
                pins_len: 0,
                pin_cite_span: None,
                parens_start: scratch.parsed.parens.len() as u32,
                parens_len: 0,
                explicit_short: None,
                url_span: None,
                diagnostic_reason: reason,
            });
            let mut m = CiteMeta::default();
            m.authority = cand.authority;
            m.form = Form::Reference;
            scratch.meta.push(m);
            scratch.raw_to_out.push(new_out);
            scratch.tmp_pin_ranges.push((scratch.norm_pins.len() as u32, 0));
            scratch.resolve_scratch.results.push(ResolutionSlot {
                antecedent: ant_raw,
                source_part: sp,
                target_part: sp,
                reason,
            });
            let pos = scratch.resolved.len();
            scratch.resolved.push(ResolvedCite {
                id: CiteId(new_out),
                span: slot.span,
                full_span: slot.span,
                style: None,
                authority: cand.authority,
                form: Form::Reference,
                format: None,
                signal: crate::model::SignalKind::None,
                unit_kind: None,
                in_quote: false,
                ambiguous: false,
                alias_backed: false,
                cluster_id: None,
                antecedent: ant_out,
                pins_start: scratch.norm_pins.len() as u32,
                pins_len: 0,
                own_key: Default::default(),
                raw_index: new_ri,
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
        if !(std::arch::is_x86_feature_detected!("avx2") && std::arch::is_x86_feature_detected!("fma")) {
            return;
        }
        #[cfg(target_arch = "x86")]
        use std::arch::x86::*;
        #[cfg(target_arch = "x86_64")]
        use std::arch::x86_64::*;

        let mut max_rel_exp = 0.0f32;
        let mut max_abs_silu = 0.0f32;
        for step in -800..=800 {
            let x = step as f32 * 0.1;
            let (got_e, got_s) = unsafe {
                let v = _mm256_set1_ps(x);
                let mut oe = [0.0f32; 8];
                let mut os = [0.0f32; 8];
                _mm256_storeu_ps(oe.as_mut_ptr(), avx2::exp_ps_avx2(v));
                _mm256_storeu_ps(os.as_mut_ptr(), avx2::silu_ps_avx2(v));
                (oe[0], os[0])
            };
            let exp = x.exp();
            max_rel_exp = max_rel_exp.max((got_e - exp).abs() / exp.max(1e-30));
            max_abs_silu = max_abs_silu.max((got_s - silu_scalar(x)).abs());
        }
        assert!(max_rel_exp < 2e-6, "avx2 exp max_rel={max_rel_exp}");
        assert!(max_abs_silu < 2e-5, "avx2 silu max_abs={max_abs_silu}");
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
            detection_tier: crate::Tier::Safest,
            resolution_tier: crate::Tier::Safest,
            ..crate::Options::default()
        };
        assert_eq!(opts_off.residual_mode, None, "residual_mode must be off by default");

        let mut scratch = Scratch::new();
        let (_view, rdoc) = crate::v2::link::extract_with_residuals_into(doc, &opts_off, &mut scratch);
        assert!(!rdoc.slots.is_empty(), "expected non-empty residual slots");

        let weights = CiteResWeights::embedded();
        let mut s_avx = ResKernelScratch::new();
        let mut s_sca = ResKernelScratch::new();
        let p_avx = score_doc(weights, &rdoc, SimdMode::Avx2, &mut s_avx).to_vec();
        let p_sca = score_doc(weights, &rdoc, SimdMode::Scalar, &mut s_sca).to_vec();
        assert_eq!(p_avx.len(), p_sca.len());

        let mut max_dp = 0.0f32;
        let mut max_dz = 0.0f32;
        for (a, b) in p_avx.iter().zip(p_sca.iter()) {
            assert_eq!(a.slot_id, b.slot_id);
            assert_eq!(a.best_cand, b.best_cand, "slot {} cand mismatch", a.slot_id);
            max_dp = max_dp.max((a.p_best - b.p_best).abs());
            max_dz = max_dz.max((a.z_gate - b.z_gate).abs());
        }
        assert!(max_dp < 2e-5 && max_dz < 1e-4, "AVX2 vs scalar drift: max_dp={max_dp} max_dz={max_dz}");

        // End-to-end check via `Options::residual_mode`
        let opts_on = crate::Options {
            residual_mode: Some(crate::ResidualMode::Balanced),
            ..opts_off
        };
        let v_on = crate::v2::link::extract_into(doc, &opts_on, &mut scratch);
        let projected = v_on.project_citations();
        let resolutions = v_on.project_resolutions();
        let authorities = v_on.project_authorities();
        assert!(!projected.is_empty() && !resolutions.is_empty() && !authorities.is_empty());
    }
}

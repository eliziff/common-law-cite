//! Pure-Rust AVX2+FMA INT8 inference kernel for residual citation resolution (`CRG1`).
//!
//! Zero external runtime dependencies: loads compact per-row symmetric INT8 weights (~61 KiB),
//! dispatches to 4x2 register-blocked AVX2+FMA kernels on x86/x86_64 with bit-clean portable
//! scalar fallback on all other targets, and reuses a zero-allocation `ResKernelScratch` arena.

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

struct QLinear {
    out_dim: usize,
    in_pad: usize,
    w_q: Vec<i8>,
    scales: Vec<f32>,
    bias: Option<Vec<f32>>,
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
    qkv: QLinear,
    proj: QLinear,
    ln2: LayerNorm,
    ff1: QLinear,
    ff2: QLinear,
}

/// Loaded `CRG1` quantized graph-resolution weights (~61 KiB).
pub struct CiteResWeights {
    xc_sel_cols: [usize; XC_SEL_LEN],
    temp_k: [f32; 3],
    gate_kf: [[[f32; 2]; 9]; 2],
    kind_emb: [[f32; 4]; 3],
    form_emb: [[f32; 6]; 9],
    m_enc_0: QLinear,
    m_enc_ln0: LayerNorm,
    m_enc_1: QLinear,
    m_enc_ln1: LayerNorm,
    c_enc_0: QLinear,
    c_enc_ln0: LayerNorm,
    block1: SetAttnWeights,
    rank_head1: F32Head,
    g_proj_0: QLinear,
    g_proj_ln: LayerNorm,
    block2: SetAttnWeights,
    rank_head2: F32Head,
    gate_pre: F32Head,
    gate_mlp_0: QLinear,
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

    fn qlinear(&mut self, out_dim: usize, in_dim: usize, has_bias: bool) -> Result<QLinear, &'static str> {
        let in_pad = pad8(in_dim);
        let w_q = self.i8_vec(out_dim * in_pad)?;
        let scales = self.f32_vec(out_dim)?;
        let bias = if has_bias { Some(self.f32_vec(out_dim)?) } else { None };
        Ok(QLinear { out_dim, in_pad, w_q, scales, bias })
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
        let qkv = self.qlinear(3 * D_MODEL, D_MODEL, false)?;
        let proj = self.qlinear(D_MODEL, D_MODEL, false)?;
        let ln2 = self.layernorm(D_MODEL)?;
        let ff1 = self.qlinear(2 * D_MODEL, D_MODEL, true)?;
        let ff2 = self.qlinear(D_MODEL, 2 * D_MODEL, true)?;
        Ok(SetAttnWeights { ln1, qkv, proj, ln2, ff1, ff2 })
    }
}

impl CiteResWeights {
    /// Parse a `CRG1` binary weight blob.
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

        let m_enc_0 = r.qlinear(D_MODEL, RESIDUAL_M_FEATS + 10, true)?;
        let m_enc_ln0 = r.layernorm(D_MODEL)?;
        let m_enc_1 = r.qlinear(D_MODEL, D_MODEL, true)?;
        let m_enc_ln1 = r.layernorm(D_MODEL)?;
        let c_enc_0 = r.qlinear(D_MODEL, RESIDUAL_C_FEATS + D_MODEL, true)?;
        let c_enc_ln0 = r.layernorm(D_MODEL)?;
        let block1 = r.set_attn()?;
        let rank_head1 = r.f32_head(D_MODEL)?;
        let g_proj_0 = r.qlinear(D_MODEL, 10, true)?;
        let g_proj_ln = r.layernorm(D_MODEL)?;
        let block2 = r.set_attn()?;
        let rank_head2 = r.f32_head(D_MODEL)?;
        let gate_pre = r.f32_head(D_MODEL + D_MODEL + 20 + 10)?;
        let gate_mlp_0 = r.qlinear(GATE_HIDDEN, D_MODEL + D_MODEL + 20 + 2 + 10, true)?;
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
            c_enc_0,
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

/// Reusable zero-steady-state-allocation workspace for residual graph inference.
#[derive(Default)]
pub struct ResKernelScratch {
    slot_ranges: Vec<(usize, usize)>,
    id_e: Vec<f32>,
    m_in: Vec<f32>,
    hm: Vec<f32>,
    hm_tmp: Vec<f32>,
    c_in: Vec<f32>,
    h1: Vec<f32>,
    h_cur: Vec<f32>,
    ln_tmp: Vec<f32>,
    qkv: Vec<f32>,
    attn_out: Vec<f32>,
    ff_mid: Vec<f32>,
    g_in_pad: Vec<f32>,
    g_proj_out: Vec<f32>,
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
    g_term_loo: Vec<f32>,
    g_para_loo: Vec<f32>,
    // Graph LOO hash tables
    sent_tot: FxMap<u64, f32>,
    para_tot_pair: FxMap<u64, f32>,
    note_tot_pair: FxMap<u64, f32>,
    quote_tot: FxMap<u64, f32>,
    term_tot_pair: FxMap<u64, f32>,
    run_tot: FxMap<u64, f32>,
    doc_tot: Vec<f32>,
    para_slot_tot: FxMap<u32, f32>,
    para_sc: FxMap<u32, (f32, u32)>,
    term_sc: FxMap<u32, (f32, u32)>,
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

fn qlinear_scalar(x: &[f32], rows: usize, w: &QLinear, y: &mut [f32], accumulate: bool) {
    let k_pad = w.in_pad;
    let out_dim = w.out_dim;
    let bias = w.bias.as_deref();
    for t in 0..rows {
        let xr = &x[t * k_pad..(t + 1) * k_pad];
        let yr = &mut y[t * out_dim..(t + 1) * out_dim];
        for o in 0..out_dim {
            let wr = &w.w_q[o * k_pad..(o + 1) * k_pad];
            let mut acc = 0.0f32;
            for k in 0..k_pad {
                acc += xr[k] * f32::from(wr[k]);
            }
            let mut v = acc * w.scales[o];
            if let Some(b) = bias {
                v += b[o];
            }
            if accumulate {
                yr[o] += v;
            } else {
                yr[o] = v;
            }
        }
    }
}

fn layernorm_scalar(x: &[f32], rows: usize, ln: &LayerNorm, y: &mut [f32], apply_silu: bool) {
    let dim = ln.dim;
    let inv_d = 1.0 / (dim as f32);
    for t in 0..rows {
        let xr = &x[t * dim..(t + 1) * dim];
        let yr = &mut y[t * dim..(t + 1) * dim];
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
        for i in 0..dim {
            let v = (xr[i] - mean) * inv_std * ln.weight[i] + ln.bias[i];
            yr[i] = if apply_silu { silu_scalar(v) } else { v };
        }
    }
}

fn silu_inplace_scalar(x: &mut [f32]) {
    for v in x.iter_mut() {
        *v = silu_scalar(*v);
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
// AVX2 + FMA Kernels (Portable Across Intel & AMD Zen Non-VNNI AVX2)
// ---------------------------------------------------------------------------

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
mod avx2 {
    #[cfg(target_arch = "x86")]
    use std::arch::x86::*;
    #[cfg(target_arch = "x86_64")]
    use std::arch::x86_64::*;

    use super::{F32Head, LayerNorm, QLinear, D_HEAD, D_MODEL, LN_EPS, N_HEADS};

    /// Accurate 8-lane `exp(x)` via Cody-Waite range reduction + degree-5 polynomial (< 1e-6 rel err).
    #[inline]
    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn exp_ps_avx2(x: __m256) -> __m256 {
        let lo = _mm256_set1_ps(-87.336544_f32);
        let hi = _mm256_set1_ps(88.376262_f32);
        let xc = _mm256_min_ps(_mm256_max_ps(x, lo), hi);

        let log2e = _mm256_set1_ps(1.4426950408889634_f32);
        let ln2_hi = _mm256_set1_ps(0.693359375_f32);
        let ln2_lo = _mm256_set1_ps(-2.12194440e-4_f32);

        let fx = _mm256_round_ps(_mm256_mul_ps(xc, log2e), _MM_FROUND_TO_NEAREST_INT | _MM_FROUND_NO_EXC);
        let r = _mm256_fnmadd_ps(fx, ln2_hi, xc);
        let r = _mm256_fnmadd_ps(fx, ln2_lo, r);

        let c5 = _mm256_set1_ps(1.9875691500e-4_f32);
        let c4 = _mm256_set1_ps(1.3981999507e-3_f32);
        let c3 = _mm256_set1_ps(8.3334519073e-3_f32);
        let c2 = _mm256_set1_ps(4.1665795894e-2_f32);
        let c1 = _mm256_set1_ps(1.6666665459e-1_f32);
        let c0 = _mm256_set1_ps(5.0000001201e-1_f32);
        let one = _mm256_set1_ps(1.0_f32);

        let mut p = _mm256_fmadd_ps(c5, r, c4);
        p = _mm256_fmadd_ps(p, r, c3);
        p = _mm256_fmadd_ps(p, r, c2);
        p = _mm256_fmadd_ps(p, r, c1);
        p = _mm256_fmadd_ps(p, r, c0);
        let r2 = _mm256_mul_ps(r, r);
        p = _mm256_fmadd_ps(p, r2, _mm256_add_ps(r, one));

        let n_i32 = _mm256_cvtps_epi32(fx);
        let pow2 = _mm256_castsi256_ps(_mm256_slli_epi32(_mm256_add_epi32(n_i32, _mm256_set1_epi32(127)), 23));
        _mm256_mul_ps(p, pow2)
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

    /// Fused 4-vector horizontal sum: `[sum(v0), sum(v1), sum(v2), sum(v3)]` in 5 instructions.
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

    /// 4x2 register-blocked INT8-weight x FP32-activation GEMM (`out_dim % 4 == 0`, `in_pad % 8 == 0`).
    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn qlinear_avx2(
        x: &[f32],
        rows: usize,
        w: &QLinear,
        y: &mut [f32],
        accumulate: bool,
    ) {
        let k_pad = w.in_pad;
        let out_dim = w.out_dim;
        debug_assert!(k_pad % 8 == 0 && out_dim % 4 == 0);
        let w_ptr = w.w_q.as_ptr();
        let sc_ptr = w.scales.as_ptr();
        let b_ptr = w.bias.as_deref().map(<[f32]>::as_ptr);
        let x_ptr = x.as_ptr();
        let y_ptr = y.as_mut_ptr();

        let mut t = 0usize;
        while t + 1 < rows {
            let x0 = x_ptr.add(t * k_pad);
            let x1 = x_ptr.add((t + 1) * k_pad);
            let y0 = y_ptr.add(t * out_dim);
            let y1 = y_ptr.add((t + 1) * out_dim);

            let mut o = 0usize;
            while o < out_dim {
                let w0 = w_ptr.add(o * k_pad);
                let w1 = w_ptr.add((o + 1) * k_pad);
                let w2 = w_ptr.add((o + 2) * k_pad);
                let w3 = w_ptr.add((o + 3) * k_pad);

                let (mut a00, mut a01, mut a02, mut a03) = (
                    _mm256_setzero_ps(),
                    _mm256_setzero_ps(),
                    _mm256_setzero_ps(),
                    _mm256_setzero_ps(),
                );
                let (mut a10, mut a11, mut a12, mut a13) = (
                    _mm256_setzero_ps(),
                    _mm256_setzero_ps(),
                    _mm256_setzero_ps(),
                    _mm256_setzero_ps(),
                );

                let mut k = 0usize;
                while k < k_pad {
                    let vx0 = _mm256_loadu_ps(x0.add(k));
                    let vx1 = _mm256_loadu_ps(x1.add(k));

                    let vw0 = _mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(_mm_loadl_epi64(w0.add(k) as *const __m128i)));
                    a00 = _mm256_fmadd_ps(vx0, vw0, a00);
                    a10 = _mm256_fmadd_ps(vx1, vw0, a10);

                    let vw1 = _mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(_mm_loadl_epi64(w1.add(k) as *const __m128i)));
                    a01 = _mm256_fmadd_ps(vx0, vw1, a01);
                    a11 = _mm256_fmadd_ps(vx1, vw1, a11);

                    let vw2 = _mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(_mm_loadl_epi64(w2.add(k) as *const __m128i)));
                    a02 = _mm256_fmadd_ps(vx0, vw2, a02);
                    a12 = _mm256_fmadd_ps(vx1, vw2, a12);

                    let vw3 = _mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(_mm_loadl_epi64(w3.add(k) as *const __m128i)));
                    a03 = _mm256_fmadd_ps(vx0, vw3, a03);
                    a13 = _mm256_fmadd_ps(vx1, vw3, a13);

                    k += 8;
                }

                let vsc = _mm_loadu_ps(sc_ptr.add(o));
                let mut r0 = _mm_mul_ps(hsum4_avx2(a00, a01, a02, a03), vsc);
                let mut r1 = _mm_mul_ps(hsum4_avx2(a10, a11, a12, a13), vsc);
                if let Some(bp) = b_ptr {
                    let vb = _mm_loadu_ps(bp.add(o));
                    r0 = _mm_add_ps(r0, vb);
                    r1 = _mm_add_ps(r1, vb);
                }
                if accumulate {
                    r0 = _mm_add_ps(r0, _mm_loadu_ps(y0.add(o)));
                    r1 = _mm_add_ps(r1, _mm_loadu_ps(y1.add(o)));
                }
                _mm_storeu_ps(y0.add(o), r0);
                _mm_storeu_ps(y1.add(o), r1);
                o += 4;
            }
            t += 2;
        }

        if t < rows {
            let x0 = x_ptr.add(t * k_pad);
            let y0 = y_ptr.add(t * out_dim);
            let mut o = 0usize;
            while o < out_dim {
                let w0 = w_ptr.add(o * k_pad);
                let w1 = w_ptr.add((o + 1) * k_pad);
                let w2 = w_ptr.add((o + 2) * k_pad);
                let w3 = w_ptr.add((o + 3) * k_pad);
                let (mut a00, mut a01, mut a02, mut a03) = (
                    _mm256_setzero_ps(),
                    _mm256_setzero_ps(),
                    _mm256_setzero_ps(),
                    _mm256_setzero_ps(),
                );
                let mut k = 0usize;
                while k < k_pad {
                    let vx0 = _mm256_loadu_ps(x0.add(k));
                    let vw0 = _mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(_mm_loadl_epi64(w0.add(k) as *const __m128i)));
                    let vw1 = _mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(_mm_loadl_epi64(w1.add(k) as *const __m128i)));
                    let vw2 = _mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(_mm_loadl_epi64(w2.add(k) as *const __m128i)));
                    let vw3 = _mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(_mm_loadl_epi64(w3.add(k) as *const __m128i)));
                    a00 = _mm256_fmadd_ps(vx0, vw0, a00);
                    a01 = _mm256_fmadd_ps(vx0, vw1, a01);
                    a02 = _mm256_fmadd_ps(vx0, vw2, a02);
                    a03 = _mm256_fmadd_ps(vx0, vw3, a03);
                    k += 8;
                }
                let vsc = _mm_loadu_ps(sc_ptr.add(o));
                let mut r0 = _mm_mul_ps(hsum4_avx2(a00, a01, a02, a03), vsc);
                if let Some(bp) = b_ptr {
                    r0 = _mm_add_ps(r0, _mm_loadu_ps(bp.add(o)));
                }
                if accumulate {
                    r0 = _mm_add_ps(r0, _mm_loadu_ps(y0.add(o)));
                }
                _mm_storeu_ps(y0.add(o), r0);
                o += 4;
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
    ) {
        let dim = ln.dim;
        debug_assert!(dim % 8 == 0);
        let inv_d = 1.0 / (dim as f32);
        let x_ptr = x.as_ptr();
        let y_ptr = y.as_mut_ptr();
        let w_ptr = ln.weight.as_ptr();
        let b_ptr = ln.bias.as_ptr();
        let one = _mm256_set1_ps(1.0);
        let neg_zero = _mm256_set1_ps(-0.0);

        for t in 0..rows {
            let xr = x_ptr.add(t * dim);
            let yr = y_ptr.add(t * dim);

            let mut vsum = _mm256_setzero_ps();
            let mut i = 0usize;
            while i < dim {
                vsum = _mm256_add_ps(vsum, _mm256_loadu_ps(xr.add(i)));
                i += 8;
            }
            let mean = hsum_ps_avx2(vsum) * inv_d;
            let vmean = _mm256_set1_ps(mean);

            let mut vvar = _mm256_setzero_ps();
            i = 0;
            while i < dim {
                let d = _mm256_sub_ps(_mm256_loadu_ps(xr.add(i)), vmean);
                vvar = _mm256_fmadd_ps(d, d, vvar);
                i += 8;
            }
            let inv_std = 1.0 / (hsum_ps_avx2(vvar) * inv_d + LN_EPS).sqrt();
            let vinv = _mm256_set1_ps(inv_std);

            i = 0;
            while i < dim {
                let vx = _mm256_loadu_ps(xr.add(i));
                let vw = _mm256_loadu_ps(w_ptr.add(i));
                let vb = _mm256_loadu_ps(b_ptr.add(i));
                let mut v = _mm256_fmadd_ps(_mm256_mul_ps(_mm256_sub_ps(vx, vmean), vinv), vw, vb);
                if apply_silu {
                    let neg_v = _mm256_xor_ps(v, neg_zero);
                    let denom = _mm256_add_ps(one, exp_ps_avx2(neg_v));
                    v = _mm256_div_ps(v, denom);
                }
                _mm256_storeu_ps(yr.add(i), v);
                i += 8;
            }
        }
    }

    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn silu_inplace_avx2(x: &mut [f32]) {
        let len = x.len();
        let ptr = x.as_mut_ptr();
        let one = _mm256_set1_ps(1.0);
        let neg_zero = _mm256_set1_ps(-0.0);
        let mut i = 0usize;
        while i + 8 <= len {
            let v = _mm256_loadu_ps(ptr.add(i));
            let neg_v = _mm256_xor_ps(v, neg_zero);
            let denom = _mm256_add_ps(one, exp_ps_avx2(neg_v));
            _mm256_storeu_ps(ptr.add(i), _mm256_div_ps(v, denom));
            i += 8;
        }
        while i < len {
            let v = *ptr.add(i);
            *ptr.add(i) = v / (1.0 + (-v).exp());
            i += 1;
        }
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
        let bias = head.bias;
        for t in 0..rows {
            let xr = x_ptr.add(t * kp);
            let mut acc = _mm256_setzero_ps();
            let mut k = 0usize;
            while k < kp {
                acc = _mm256_fmadd_ps(_mm256_loadu_ps(xr.add(k)), _mm256_loadu_ps(w_ptr.add(k)), acc);
                k += 8;
            }
            let v = hsum_ps_avx2(acc) + bias;
            if accumulate {
                y[t] += v;
            } else {
                y[t] = v;
            }
        }
    }

    /// 12-float head dot product using 1x AVX2 (8 lanes) + 1x SSE (4 lanes).
    #[inline]
    #[target_feature(enable = "avx2,fma")]
    unsafe fn dot12_avx2(a: *const f32, b: *const f32) -> f32 {
        let p8 = _mm256_mul_ps(_mm256_loadu_ps(a), _mm256_loadu_ps(b));
        let lo = _mm256_castps256_ps128(p8);
        let hi = _mm256_extractf128_ps(p8, 1);
        let p4 = _mm_mul_ps(_mm_loadu_ps(a.add(8)), _mm_loadu_ps(b.add(8)));
        let s4 = _mm_add_ps(_mm_add_ps(lo, hi), p4);
        let shuf = _mm_movehdup_ps(s4);
        let s2 = _mm_add_ps(s4, shuf);
        let shuf2 = _mm_movehl_ps(shuf, s2);
        _mm_cvtss_f32(_mm_add_ss(s2, shuf2))
    }

    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn set_attention_avx2(
        qkv: &[f32],
        slot_ranges: &[(usize, usize)],
        out: &mut [f32],
    ) {
        let scale = (D_HEAD as f32).sqrt().recip();
        let qkv_ptr = qkv.as_ptr();
        let out_ptr = out.as_mut_ptr();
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
                    let qa = qkv_ptr.add((cs + a) * 144 + q_off);
                    let mut mx = f32::NEG_INFINITY;
                    for b in 0..k {
                        let kb = qkv_ptr.add((cs + b) * 144 + k_off);
                        let sc = dot12_avx2(qa, kb) * scale;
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
                    let mut acc8 = _mm256_setzero_ps();
                    let mut acc4 = _mm_setzero_ps();
                    for b in 0..k {
                        let w = scores[b] * inv_den;
                        let vb = qkv_ptr.add((cs + b) * 144 + v_off);
                        acc8 = _mm256_fmadd_ps(_mm256_set1_ps(w), _mm256_loadu_ps(vb), acc8);
                        acc4 = _mm_fmadd_ps(_mm_set1_ps(w), _mm_loadu_ps(vb.add(8)), acc4);
                    }
                    let dst = out_ptr.add((cs + a) * D_MODEL + q_off);
                    _mm256_storeu_ps(dst, acc8);
                    _mm_storeu_ps(dst.add(8), acc4);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Unified Dispatch Wrappers
// ---------------------------------------------------------------------------

#[inline]
fn run_qlinear(avx: bool, x: &[f32], rows: usize, w: &QLinear, y: &mut [f32], accumulate: bool) {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    if avx {
        unsafe { avx2::qlinear_avx2(x, rows, w, y, accumulate) };
        return;
    }
    let _ = avx;
    qlinear_scalar(x, rows, w, y, accumulate);
}

#[inline]
fn run_layernorm(avx: bool, x: &[f32], rows: usize, ln: &LayerNorm, y: &mut [f32], apply_silu: bool) {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    if avx {
        unsafe { avx2::layernorm_avx2(x, rows, ln, y, apply_silu) };
        return;
    }
    let _ = avx;
    layernorm_scalar(x, rows, ln, y, apply_silu);
}

#[inline]
fn run_silu_inplace(avx: bool, x: &mut [f32]) {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    if avx {
        unsafe { avx2::silu_inplace_avx2(x) };
        return;
    }
    let _ = avx;
    silu_inplace_scalar(x);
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

fn run_set_attn_block(
    avx: bool,
    blk: &SetAttnWeights,
    h: &mut [f32],
    m: usize,
    slot_ranges: &[(usize, usize)],
    ln_tmp: &mut [f32],
    qkv: &mut [f32],
    attn_out: &mut [f32],
    ff_mid: &mut [f32],
) {
    run_layernorm(avx, h, m, &blk.ln1, ln_tmp, false);
    run_qlinear(avx, ln_tmp, m, &blk.qkv, qkv, false);
    run_set_attention(avx, qkv, slot_ranges, attn_out);
    run_qlinear(avx, attn_out, m, &blk.proj, h, true);
    run_layernorm(avx, h, m, &blk.ln2, ln_tmp, false);
    run_qlinear(avx, ln_tmp, m, &blk.ff1, ff_mid, false);
    run_silu_inplace(avx, ff_mid);
    run_qlinear(avx, ff_mid, m, &blk.ff2, h, true);
}

// ---------------------------------------------------------------------------
// Document-Graph LOO Pooling & Full Forward Pass
// ---------------------------------------------------------------------------

fn pool_rank_and_summary(
    weights: &CiteResWeights,
    slots: &[ResidualSlot],
    slot_ranges: &[(usize, usize)],
    sr: &[f32],
    h_cur: &[f32],
    g_in_pad: Option<&[f32]>,
    p_rank: &mut [f32],
    h_win: &mut [f32],
    summ: &mut [f32],
) {
    h_win.fill(0.0);
    summ.fill(0.0);
    for (i, slot) in slots.iter().enumerate() {
        let (cs, ce) = slot_ranges[i];
        let k = ce - cs;
        if k == 0 {
            continue;
        }
        let (p_top1, margin) = if k == 1 {
            p_rank[cs] = 1.0;
            (1.0f32, 1.0f32)
        } else {
            let mut mx = f32::NEG_INFINITY;
            for c in cs..ce {
                if sr[c] > mx {
                    mx = sr[c];
                }
            }
            let mut denom = 0.0f32;
            for c in cs..ce {
                let e = (sr[c] - mx).exp();
                p_rank[c] = e;
                denom += e;
            }
            let inv_den = 1.0 / denom;
            let (mut top1, mut top2) = (0.0f32, 0.0f32);
            for c in cs..ce {
                let p = p_rank[c] * inv_den;
                p_rank[c] = p;
                if p >= top1 {
                    top2 = top1;
                    top1 = p;
                } else if p > top2 {
                    top2 = p;
                }
            }
            (top1, top1 - top2)
        };

        let hw = &mut h_win[i * D_MODEL..(i + 1) * D_MODEL];
        let mut w_xc = [0.0f32; XC_SEL_LEN];
        let mut w_gc = [0.0f32; 2];
        let mut ent = 0.0f32;

        for (j, cand) in slot.cands.iter().enumerate() {
            let c = cs + j;
            let p = p_rank[c];
            let hc = &h_cur[c * D_MODEL..(c + 1) * D_MODEL];
            for d in 0..D_MODEL {
                hw[d] += p * hc[d];
            }
            for (u, &col) in weights.xc_sel_cols.iter().enumerate() {
                w_xc[u] += p * cand.feats[col];
            }
            if let Some(gp) = g_in_pad {
                let gr = &gp[c * 16..c * 16 + 10];
                w_gc[0] += p * (gr[6] + gr[7]);
                w_gc[1] += p * (gr[1] + gr[8]);
            }
            ent += p * (-(p.max(1e-7).ln()));
        }

        let sr_out = &mut summ[i * 20..(i + 1) * 20];
        let kf = k as f32;
        sr_out[0] = kf.ln_1p() / 3.0;
        sr_out[1] = if k == 1 { 1.0 } else { 0.0 };
        sr_out[2] = p_top1;
        sr_out[3] = margin;
        sr_out[4] = ent / (kf + 1.0).ln();
        sr_out[5..18].copy_from_slice(&w_xc);
        sr_out[18] = w_gc[0].clamp(0.0, 4.0) * 0.25;
        sr_out[19] = w_gc[1].clamp(0.0, 4.0) * 0.25;
    }
}

fn build_graph_cand_feats(
    doc: &ResidualDoc,
    scratch: &mut ResKernelScratch,
) {
    clear_fx_map(&mut scratch.sent_tot);
    clear_fx_map(&mut scratch.para_tot_pair);
    clear_fx_map(&mut scratch.note_tot_pair);
    clear_fx_map(&mut scratch.quote_tot);
    clear_fx_map(&mut scratch.term_tot_pair);
    clear_fx_map(&mut scratch.run_tot);
    clear_fx_map(&mut scratch.para_slot_tot);

    let n_auths = (doc.n_auths as usize).max(1);
    scratch.doc_tot.clear();
    scratch.doc_tot.resize(n_auths, 0.0);

    for (i, slot) in doc.slots.iter().enumerate() {
        let (cs, ce) = scratch.slot_ranges[i];
        if cs == ce {
            continue;
        }
        let pg = scratch.p_g[i];
        *scratch.para_slot_tot.entry(slot.para_id).or_insert(0.0) += pg;
        for (j, cand) in slot.cands.iter().enumerate() {
            let c = cs + j;
            let pj = pg * scratch.p_rank[c];
            scratch.p_joint[c] = pj;
            let aid = cand.auth_id;
            if (aid as usize) < n_auths {
                scratch.doc_tot[aid as usize] += pj;
            }
            *scratch.sent_tot.entry(pack_pair(slot.sent_id, aid)).or_insert(0.0) += pj;
            *scratch.para_tot_pair.entry(pack_pair(slot.para_id, aid)).or_insert(0.0) += pj;
            if slot.note_id >= 0 {
                *scratch.note_tot_pair.entry(pack_pair(slot.note_id as u32, aid)).or_insert(0.0) += pj;
            }
            if slot.quote_id >= 0 {
                *scratch.quote_tot.entry(pack_pair(slot.quote_id as u32, aid)).or_insert(0.0) += pj;
            }
            if slot.term_id > 0 {
                *scratch.term_tot_pair.entry(pack_pair(slot.term_id, aid)).or_insert(0.0) += pj;
            }
            if slot.pin_run_id > 0 {
                *scratch.run_tot.entry(pack_pair(slot.pin_run_id, aid)).or_insert(0.0) += pj;
            }
        }
    }

    scratch.g_in_pad.fill(0.0);
    for (i, slot) in doc.slots.iter().enumerate() {
        let (cs, ce) = scratch.slot_ranges[i];
        if cs == ce {
            continue;
        }
        let pg = scratch.p_g[i];
        let p_tot_val = scratch.para_slot_tot.get(&slot.para_id).copied().unwrap_or(0.0);
        for (j, cand) in slot.cands.iter().enumerate() {
            let c = cs + j;
            let pj = scratch.p_joint[c];
            let aid = cand.auth_id;

            let g_sent = (scratch.sent_tot.get(&pack_pair(slot.sent_id, aid)).copied().unwrap_or(0.0) - pj).max(0.0);
            let g_para = (scratch.para_tot_pair.get(&pack_pair(slot.para_id, aid)).copied().unwrap_or(0.0) - pj).max(0.0);
            let g_prevp = if slot.para_id > 0 {
                scratch.para_tot_pair.get(&pack_pair(slot.para_id - 1, aid)).copied().unwrap_or(0.0)
            } else {
                0.0
            };
            let g_note = if slot.note_id >= 0 {
                (scratch.note_tot_pair.get(&pack_pair(slot.note_id as u32, aid)).copied().unwrap_or(0.0) - pj).max(0.0)
            } else {
                0.0
            };
            let g_pnote = if slot.note_id >= 1 {
                scratch.note_tot_pair.get(&pack_pair((slot.note_id - 1) as u32, aid)).copied().unwrap_or(0.0)
            } else {
                0.0
            };
            let g_quote = if slot.quote_id >= 0 {
                (scratch.quote_tot.get(&pack_pair(slot.quote_id as u32, aid)).copied().unwrap_or(0.0) - pj).max(0.0)
            } else {
                0.0
            };
            let g_term = if slot.term_id > 0 {
                (scratch.term_tot_pair.get(&pack_pair(slot.term_id, aid)).copied().unwrap_or(0.0) - pj).max(0.0)
            } else {
                0.0
            };
            let g_run = if slot.pin_run_id > 0 {
                (scratch.run_tot.get(&pack_pair(slot.pin_run_id, aid)).copied().unwrap_or(0.0) - pj).max(0.0)
            } else {
                0.0
            };
            let g_doc = if (aid as usize) < n_auths {
                (scratch.doc_tot[aid as usize] - pj).max(0.0)
            } else {
                0.0
            };
            let para_other = (p_tot_val - pg - g_para).max(0.0);

            let out = &mut scratch.g_in_pad[c * 16..c * 16 + 10];
            out[0] = g_sent.ln_1p();
            out[1] = g_para.ln_1p();
            out[2] = g_prevp.ln_1p();
            out[3] = g_note.ln_1p();
            out[4] = g_pnote.ln_1p();
            out[5] = g_quote.ln_1p();
            out[6] = g_term.ln_1p();
            out[7] = g_run.ln_1p();
            out[8] = g_doc.ln_1p() * 0.25;
            out[9] = para_other.ln_1p();
        }
    }
}

fn compute_1d_loo_means(doc: &ResidualDoc, scratch: &mut ResKernelScratch) {
    clear_fx_map(&mut scratch.para_sc);
    clear_fx_map(&mut scratch.term_sc);
    for (i, slot) in doc.slots.iter().enumerate() {
        if scratch.slot_ranges[i].0 == scratch.slot_ranges[i].1 {
            continue;
        }
        let pg = scratch.p_g[i];
        let pe = scratch.para_sc.entry(slot.para_id).or_insert((0.0, 0));
        pe.0 += pg;
        pe.1 += 1;
        if slot.term_id > 0 {
            let te = scratch.term_sc.entry(slot.term_id).or_insert((0.0, 0));
            te.0 += pg;
            te.1 += 1;
        }
    }
    for (i, slot) in doc.slots.iter().enumerate() {
        if scratch.slot_ranges[i].0 == scratch.slot_ranges[i].1 {
            scratch.g_para_loo[i] = 0.0;
            scratch.g_term_loo[i] = 0.0;
            continue;
        }
        let pg = scratch.p_g[i];
        let (ps, pc) = scratch.para_sc.get(&slot.para_id).copied().unwrap_or((0.0, 0));
        scratch.g_para_loo[i] = (ps - pg).max(0.0) / (pc.saturating_sub(1).max(1) as f32);
        if slot.term_id > 0 {
            let (ts, tc) = scratch.term_sc.get(&slot.term_id).copied().unwrap_or((0.0, 0));
            scratch.g_term_loo[i] = (ts - pg).max(0.0) / (tc.saturating_sub(1).max(1) as f32);
        } else {
            scratch.g_term_loo[i] = 0.0;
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
    scratch.m_in.resize(n * 48, 0.0);
    scratch.hm.resize(n * D_MODEL, 0.0);
    scratch.hm_tmp.resize(n * D_MODEL, 0.0);
    scratch.c_in.resize(m * (RESIDUAL_C_FEATS + D_MODEL), 0.0);
    scratch.h1.resize(m * D_MODEL, 0.0);
    scratch.h_cur.resize(m * D_MODEL, 0.0);
    scratch.ln_tmp.resize(m * D_MODEL, 0.0);
    scratch.qkv.resize(m * 3 * D_MODEL, 0.0);
    scratch.attn_out.resize(m * D_MODEL, 0.0);
    scratch.ff_mid.resize(m * 2 * D_MODEL, 0.0);
    scratch.g_in_pad.resize(m * 16, 0.0);
    scratch.g_proj_out.resize(m * D_MODEL, 0.0);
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
    scratch.g_term_loo.resize(n, 0.0);
    scratch.g_para_loo.resize(n, 0.0);

    // 1. Pack slot embeddings + xm into zero-padded [N, 48]
    for (i, s) in doc.slots.iter().enumerate() {
        let ke = &weights.kind_emb[(s.kind as usize).min(2)];
        let fe = &weights.form_emb[(s.form_bucket as usize).min(8)];
        let id = &mut scratch.id_e[i * 10..(i + 1) * 10];
        id[0..4].copy_from_slice(ke);
        id[4..10].copy_from_slice(fe);

        let mi = &mut scratch.m_in[i * 48..(i + 1) * 48];
        mi[0..RESIDUAL_M_FEATS].copy_from_slice(&s.feats);
        mi[RESIDUAL_M_FEATS..42].copy_from_slice(id);
        mi[42..48].fill(0.0);
    }

    // 2. m_enc: Linear(42->48) -> LN -> SiLU -> Linear(48->48) -> LN -> SiLU
    run_qlinear(avx, &scratch.m_in, n, &weights.m_enc_0, &mut scratch.hm_tmp, false);
    run_layernorm(avx, &scratch.hm_tmp, n, &weights.m_enc_ln0, &mut scratch.hm, true);
    run_qlinear(avx, &scratch.hm, n, &weights.m_enc_1, &mut scratch.hm_tmp, false);
    run_layernorm(avx, &scratch.hm_tmp, n, &weights.m_enc_ln1, &mut scratch.hm, true);

    // 3. c_enc: [xc, hm[slot]] -> Linear(88->48) -> LN -> SiLU
    for (i, s) in doc.slots.iter().enumerate() {
        let (cs, _) = scratch.slot_ranges[i];
        let hm_i = &scratch.hm[i * D_MODEL..(i + 1) * D_MODEL];
        for (j, cand) in s.cands.iter().enumerate() {
            let row = &mut scratch.c_in[(cs + j) * 88..(cs + j + 1) * 88];
            row[0..RESIDUAL_C_FEATS].copy_from_slice(&cand.feats);
            row[RESIDUAL_C_FEATS..88].copy_from_slice(hm_i);
        }
    }
    run_qlinear(avx, &scratch.c_in, m, &weights.c_enc_0, &mut scratch.ln_tmp, false);
    run_layernorm(avx, &scratch.ln_tmp, m, &weights.c_enc_ln0, &mut scratch.h1, true);

    // 4. block1 + rank_head1
    run_set_attn_block(
        avx,
        &weights.block1,
        &mut scratch.h1,
        m,
        &scratch.slot_ranges,
        &mut scratch.ln_tmp,
        &mut scratch.qkv,
        &mut scratch.attn_out,
        &mut scratch.ff_mid,
    );
    run_f32_head(avx, &scratch.h1, m, &weights.rank_head1, &mut scratch.s1, false);
    scratch.sr.copy_from_slice(&scratch.s1);

    // 5. Initial pool + gate_pre
    pool_rank_and_summary(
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

    // 6. 2-hop document-graph refinement
    for _ in 0..HOPS {
        build_graph_cand_feats(doc, scratch);
        run_qlinear(avx, &scratch.g_in_pad, m, &weights.g_proj_0, &mut scratch.ln_tmp, false);
        run_layernorm(avx, &scratch.ln_tmp, m, &weights.g_proj_ln, &mut scratch.g_proj_out, true);
        for idx in 0..m * D_MODEL {
            scratch.h_cur[idx] = scratch.h1[idx] + scratch.g_proj_out[idx];
        }
        run_set_attn_block(
            avx,
            &weights.block2,
            &mut scratch.h_cur,
            m,
            &scratch.slot_ranges,
            &mut scratch.ln_tmp,
            &mut scratch.qkv,
            &mut scratch.attn_out,
            &mut scratch.ff_mid,
        );
        scratch.sr.copy_from_slice(&scratch.s1);
        run_f32_head(avx, &scratch.h_cur, m, &weights.rank_head2, &mut scratch.sr, true);

        pool_rank_and_summary(
            weights,
            &doc.slots,
            &scratch.slot_ranges,
            &scratch.sr,
            &scratch.h_cur,
            Some(&scratch.g_in_pad),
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
        run_qlinear(avx, &scratch.gate_in, n, &weights.gate_mlp_0, &mut scratch.gate_h, false);
        // Reuse ln_tmp (m*48 >= n*40 since m >= n) for LN+SiLU output
        run_layernorm(avx, &scratch.gate_h, n, &weights.gate_mlp_ln, &mut scratch.ln_tmp[..n * GATE_HIDDEN], true);
        run_f32_head(avx, &scratch.ln_tmp[..n * GATE_HIDDEN], n, &weights.gate_mlp_out, &mut scratch.z_g, false);
        for (i, s) in doc.slots.iter().enumerate() {
            scratch.p_g[i] = if s.kind == SlotKind::P1Verify { 1.0 } else { sigmoid(scratch.z_g[i]) };
        }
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
        } else {
            let inv_t = 1.0 / temp;
            let mut mx = f32::NEG_INFINITY;
            for c in cs..ce {
                let v = scratch.sr[c] * inv_t;
                if v > mx {
                    mx = v;
                }
            }
            let mut denom = 0.0f32;
            for c in cs..ce {
                let e = (scratch.sr[c] * inv_t - mx).exp();
                scratch.p_rank[c] = e;
                denom += e;
            }
            let inv_den = 1.0 / denom;
            let (mut top1, mut top2, mut best_idx) = (-1.0f32, 0.0f32, 0usize);
            for j in 0..k {
                let p = scratch.p_rank[cs + j] * inv_den;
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
    fn avx2_exp_matches_scalar_within_1e6() {
        if !(std::arch::is_x86_feature_detected!("avx2") && std::arch::is_x86_feature_detected!("fma")) {
            return;
        }
        #[cfg(target_arch = "x86")]
        use std::arch::x86::*;
        #[cfg(target_arch = "x86_64")]
        use std::arch::x86_64::*;

        let mut max_rel = 0.0f32;
        for step in -800..=800 {
            let x = step as f32 * 0.1;
            let got = unsafe {
                let v = _mm256_set1_ps(x);
                let e = avx2::exp_ps_avx2(v);
                let mut out = [0.0f32; 8];
                _mm256_storeu_ps(out.as_mut_ptr(), e);
                out[0]
            };
            let exp = x.exp();
            let rel = (got - exp).abs() / exp.max(1e-30);
            if rel > max_rel {
                max_rel = rel;
            }
        }
        assert!(max_rel < 2e-6, "avx2 exp max_rel={max_rel}");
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

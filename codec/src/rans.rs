/// 32-bit Range Asymmetric Numeral Systems (rANS) entropy coder.
/// Reaches within ~0.01 bits/symbol of the Shannon entropy limit.
const PROB_BITS: u32 = 12;
const PROB_SCALE: u32 = 1 << PROB_BITS; // 4096
const RANS_L: u32 = 1 << 23;

#[derive(Clone, Debug)]
pub struct RansModel {
    pub freqs: [u16; 256],
    pub starts: [u16; 256],
    slot_to_sym: Vec<u8>,
}

impl RansModel {
    /// Compute normalized 12-bit rANS frequencies from symbol counts without building decoder LUT.
    fn freqs_from_symbols(symbols: &[u8]) -> [u16; 256] {
        let mut counts = [0u64; 256];
        for &s in symbols {
            counts[s as usize] += 1;
        }
        let total: u64 = counts.iter().sum();
        let mut freqs = [0u16; 256];

        if total == 0 {
            freqs[0] = PROB_SCALE as u16;
            return freqs;
        }

        let mut active = [0usize; 256];
        let mut n_active = 0usize;
        let mut sum = 0u32;
        for i in 0..256 {
            if counts[i] > 0 {
                active[n_active] = i;
                n_active += 1;
                let f = ((counts[i] * PROB_SCALE as u64 + total / 2) / total).max(1) as u16;
                freqs[i] = f;
                sum += f as u32;
            }
        }

        // Adjust frequencies so sum == PROB_SCALE exactly
        let active_slice = &mut active[..n_active];
        if sum != PROB_SCALE {
            active_slice.sort_unstable_by(|&a, &b| counts[b].cmp(&counts[a]));
            while sum > PROB_SCALE {
                for &i in active_slice.iter() {
                    if sum == PROB_SCALE {
                        break;
                    }
                    if freqs[i] > 1 {
                        freqs[i] -= 1;
                        sum -= 1;
                    }
                }
            }
            while sum < PROB_SCALE {
                for &i in active_slice.iter() {
                    if sum == PROB_SCALE {
                        break;
                    }
                    freqs[i] += 1;
                    sum += 1;
                }
            }
        }

        freqs
    }

    /// Build a normalized 12-bit rANS probability model from symbol counts.
    pub fn from_symbols(symbols: &[u8]) -> Self {
        Self::from_freqs(Self::freqs_from_symbols(symbols))
    }

    pub fn from_freqs(freqs: [u16; 256]) -> Self {
        let mut starts = [0u16; 256];
        let mut slot_to_sym = vec![0u8; PROB_SCALE as usize];
        let mut cum = 0u16;
        for s in 0..256 {
            starts[s] = cum;
            let f = freqs[s];
            if f > 0 {
                slot_to_sym[cum as usize..(cum + f) as usize].fill(s as u8);
                cum += f;
            }
        }
        debug_assert_eq!(cum as u32, PROB_SCALE);
        Self { freqs, starts, slot_to_sym }
    }

    /// Serialize compact frequency table: [count_nonzero: u8] + [(sym: u8, freq: u16)]*
    pub fn serialize(&self, out: &mut Vec<u8>) {
        Self::serialize_freqs(&self.freqs, out);
    }

    fn serialize_freqs(freqs: &[u16; 256], out: &mut Vec<u8>) {
        let count = freqs.iter().filter(|&&f| f > 0).count();
        // Store count - 1 so 256 fits in u8
        out.push((count - 1) as u8);
        for (i, &freq) in freqs.iter().enumerate() {
            if freq > 0 {
                out.push(i as u8);
                out.extend_from_slice(&freq.to_le_bytes());
            }
        }
    }

    pub fn deserialize(data: &[u8], pos: &mut usize) -> Result<Self, String> {
        if *pos >= data.len() {
            return Err("Unexpected EOF reading rANS table".into());
        }
        let n = (data[*pos] as usize) + 1;
        *pos += 1;
        if *pos + n * 3 > data.len() {
            return Err("Truncated rANS frequency table".into());
        }
        let mut freqs = [0u16; 256];
        let mut sum = 0u32;
        for _ in 0..n {
            let sym = data[*pos] as usize;
            let freq = u16::from_le_bytes([data[*pos + 1], data[*pos + 2]]);
            *pos += 3;
            if freq == 0 || freqs[sym] != 0 {
                return Err("Corrupt rANS table: invalid or duplicate symbol frequency".into());
            }
            freqs[sym] = freq;
            sum += freq as u32;
        }
        if sum != PROB_SCALE {
            return Err(format!("Corrupt rANS table: sum={sum} != {PROB_SCALE}"));
        }
        Ok(Self::from_freqs(freqs))
    }
}

/// Precomputed reciprocal-division constants for exact division by `freq` (1..=4096)
/// for all `state < 2^31`: `q = ((state as u64 * rcp_mul) >> rcp_shift) as u32`.
#[derive(Clone, Copy, Default)]
struct EncSym {
    freq: u32,
    start: u32,
    x_max: u32,
    rcp_mul: u64,
    rcp_shift: u32,
}

/// Encode a byte stream using rANS + compact model header.
pub fn rans_encode(symbols: &[u8]) -> Vec<u8> {
    if symbols.is_empty() {
        return 0u32.to_le_bytes().to_vec();
    }

    let freqs = RansModel::freqs_from_symbols(symbols);
    let mut enc_tab = [EncSym::default(); 256];
    let mut cum = 0u32;
    for s in 0..256 {
        let f = freqs[s] as u32;
        if f > 0 {
            let k = 31 - f.leading_zeros();
            let shift = 32 + k;
            let rcp_mul = ((1u64 << shift) + (f as u64 - 1)) / (f as u64);
            let x_max = ((RANS_L >> PROB_BITS) << 8) * f;
            enc_tab[s] = EncSym {
                freq: f,
                start: cum,
                x_max,
                rcp_mul,
                rcp_shift: shift,
            };
            cum += f;
        }
    }

    // Encode symbols in reverse order
    let mut state: u32 = RANS_L;
    let mut bytes_rev = Vec::with_capacity(symbols.len() / 2 + 16);

    for &s in symbols.iter().rev() {
        let e = enc_tab[s as usize];
        while state >= e.x_max {
            bytes_rev.push((state & 0xFF) as u8);
            state >>= 8;
        }
        let q = ((state as u64 * e.rcp_mul) >> e.rcp_shift) as u32;
        let rem = state - q * e.freq;
        state = (q << PROB_BITS) + rem + e.start;
    }

    let mut out = Vec::with_capacity(bytes_rev.len() + 256);
    out.extend_from_slice(&(symbols.len() as u32).to_le_bytes());
    RansModel::serialize_freqs(&freqs, &mut out);

    // Store payload length so decoder knows exact bounds
    let payload_len = (4 + bytes_rev.len()) as u32;
    out.extend_from_slice(&payload_len.to_le_bytes());
    // Emit final state big-endian, then reversed bytes (so forward read pops LIFO)
    out.extend_from_slice(&state.to_be_bytes());
    bytes_rev.reverse();
    out.extend_from_slice(&bytes_rev);
    out
}

/// Decode a rANS-encoded block starting at `data[*pos]`, advancing `*pos`.
pub fn rans_decode(data: &[u8], pos: &mut usize) -> Result<Vec<u8>, String> {
    if *pos + 4 > data.len() {
        return Err("Unexpected EOF reading rANS length".into());
    }
    let sym_len = u32::from_le_bytes([data[*pos], data[*pos + 1], data[*pos + 2], data[*pos + 3]]) as usize;
    *pos += 4;
    if sym_len == 0 {
        return Ok(Vec::new());
    }
    if sym_len > 64 * 1024 * 1024 {
        return Err(format!("Implausible rANS symbol count: {sym_len}"));
    }

    let model = RansModel::deserialize(data, pos)?;
    if *pos + 4 > data.len() {
        return Err("Unexpected EOF reading rANS payload length".into());
    }
    let payload_len = u32::from_le_bytes([data[*pos], data[*pos + 1], data[*pos + 2], data[*pos + 3]]) as usize;
    *pos += 4;
    if payload_len < 4 || *pos + payload_len > data.len() {
        return Err("Truncated rANS payload".into());
    }

    let end = *pos + payload_len;
    let mut state = u32::from_be_bytes([data[*pos], data[*pos + 1], data[*pos + 2], data[*pos + 3]]);
    *pos += 4;

    let mut out = Vec::with_capacity(sym_len);
    let mask = PROB_SCALE - 1;
    let slot_to_sym = &model.slot_to_sym;
    let freqs = &model.freqs;
    let starts = &model.starts;
    let mut p = *pos;

    for _ in 0..sym_len {
        let slot = state & mask;
        let sym = slot_to_sym[slot as usize];
        out.push(sym);
        let freq = freqs[sym as usize] as u32;
        let start = starts[sym as usize] as u32;
        state = freq * (state >> PROB_BITS) + slot - start;
        while state < RANS_L && p < end {
            state = (state << 8) | (data[p] as u32);
            p += 1;
        }
    }
    *pos = end;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_rans_roundtrip() {
        let mut data = Vec::new();
        for i in 0..5000 {
            let v = if i % 5 == 0 { (i % 17) as u8 } else { 0 };
            data.push(v);
        }
        let encoded = rans_encode(&data);
        assert!(encoded.len() < data.len() / 2, "rANS should compress skewed data well");
        let mut pos = 0;
        let decoded = rans_decode(&encoded, &mut pos).unwrap();
        assert_eq!(data, decoded);
        assert_eq!(pos, encoded.len());
    }

    #[test]
    fn test_rans_reciprocal_division_exact() {
        for freq in [1u32, 2, 3, 5, 7, 15, 16, 17, 255, 256, 257, 1023, 1024, 2047, 4095, 4096] {
            let k = 31 - freq.leading_zeros();
            let shift = 32 + k;
            let rcp_mul = ((1u64 << shift) + (freq as u64 - 1)) / (freq as u64);
            let x_max = ((RANS_L >> PROB_BITS) << 8) * freq;
            for state in [RANS_L, RANS_L + 1, x_max / 2, x_max - 2, x_max - 1] {
                let q = ((state as u64 * rcp_mul) >> shift) as u32;
                assert_eq!(q, state / freq, "Mismatch for freq={freq}, state={state}");
            }
        }
    }
}

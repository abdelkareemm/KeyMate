//! H.264 Annex-B helpers: NAL splitting, keyframe detection, parameter sets, AVCC conversion.

pub const NAL_SLICE: u8 = 1;
pub const NAL_IDR: u8 = 5;
pub const NAL_SPS: u8 = 7;
pub const NAL_PPS: u8 = 8;

/// `(payload_start, payload_end)` of every NAL unit (payload excludes the start code and trailing
/// zero bytes that belong to the next start code).
pub fn split_nals(data: &[u8]) -> Vec<(usize, usize)> {
    let mut starts = Vec::new(); // (start code begin, payload begin)
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            let begin = if i > 0 && data[i - 1] == 0 { i - 1 } else { i };
            starts.push((begin, i + 3));
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut out = Vec::with_capacity(starts.len());
    for (k, &(_, p)) in starts.iter().enumerate() {
        let end = starts.get(k + 1).map_or(data.len(), |n| n.0);
        if p < end {
            out.push((p, end));
        }
    }
    out
}

/// NAL unit types in stream order.
pub fn nal_types(data: &[u8]) -> Vec<u8> {
    split_nals(data)
        .into_iter()
        .map(|(s, _)| data[s] & 0x1f)
        .collect()
}

pub fn is_keyframe(data: &[u8]) -> bool {
    nal_types(data).contains(&NAL_IDR)
}

pub fn has_param_sets(data: &[u8]) -> bool {
    let t = nal_types(data);
    t.contains(&NAL_SPS) && t.contains(&NAL_PPS)
}

/// Makes sure an IDR access unit carries SPS and PPS: prepends `header` (Annex-B SPS+PPS) when the
/// encoder left them out. Other access units pass through untouched.
pub fn with_param_sets(data: Vec<u8>, header: &[u8]) -> Vec<u8> {
    if header.is_empty() || !is_keyframe(&data) || has_param_sets(&data) {
        return data;
    }
    let mut v = Vec::with_capacity(header.len() + data.len());
    v.extend_from_slice(header);
    v.extend_from_slice(&data);
    v
}

/// Converts length-prefixed (AVCC, `nal_len` byte lengths) samples to Annex-B, prepending
/// `param_sets` (already Annex-B) when `keyframe`. Truncated input keeps the complete NAL units.
pub fn avcc_to_annexb(data: &[u8], nal_len: usize, param_sets: &[u8], keyframe: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + param_sets.len() + 16);
    if keyframe {
        out.extend_from_slice(param_sets);
    }
    if !(1..=4).contains(&nal_len) {
        return out;
    }
    let mut i = 0;
    while i + nal_len <= data.len() {
        let len = data[i..i + nal_len]
            .iter()
            .fold(0usize, |a, &b| (a << 8) | b as usize);
        i += nal_len;
        if len == 0 || i + len > data.len() {
            break;
        }
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(&data[i..i + len]);
        i += len;
    }
    out
}

/// Annex-B bytes for a list of raw NAL units.
pub fn join_nals(nals: &[&[u8]]) -> Vec<u8> {
    let mut v = Vec::new();
    for n in nals {
        v.extend_from_slice(&[0, 0, 0, 1]);
        v.extend_from_slice(n);
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<u8> {
        let mut v = vec![0, 0, 0, 1, 0x67, 1, 2, 3];
        v.extend_from_slice(&[0, 0, 1, 0x68, 9, 9]);
        v.extend_from_slice(&[0, 0, 0, 1, 0x65, 0xaa, 0, 0xbb]);
        v
    }

    #[test]
    fn splits_three_and_four_byte_start_codes() {
        let d = sample();
        let n = split_nals(&d);
        assert_eq!(n.len(), 3);
        assert_eq!(&d[n[0].0..n[0].1], &[0x67, 1, 2, 3]);
        assert_eq!(&d[n[1].0..n[1].1], &[0x68, 9, 9]);
        assert_eq!(&d[n[2].0..n[2].1], &[0x65, 0xaa, 0, 0xbb]);
        assert_eq!(nal_types(&d), vec![7, 8, 5]);
        assert!(is_keyframe(&d) && has_param_sets(&d));
    }

    #[test]
    fn delta_frame_is_not_a_keyframe() {
        let d = [0, 0, 0, 1, 0x41, 1, 2];
        assert!(!is_keyframe(&d));
        assert_eq!(nal_types(&d), vec![NAL_SLICE]);
        assert!(split_nals(&[]).is_empty());
        assert!(split_nals(&[1, 2, 3, 4]).is_empty());
    }

    #[test]
    fn param_sets_are_prepended_only_to_bare_idr() {
        let hdr = join_nals(&[&[0x67, 1], &[0x68, 2]]);
        let idr = vec![0, 0, 0, 1, 0x65, 5, 5];
        let out = with_param_sets(idr.clone(), &hdr);
        assert_eq!(nal_types(&out), vec![7, 8, 5]);
        let p = vec![0, 0, 0, 1, 0x41, 5];
        assert_eq!(with_param_sets(p.clone(), &hdr), p);
        let full = sample();
        assert_eq!(with_param_sets(full.clone(), &hdr), full);
    }

    #[test]
    fn avcc_converts_and_survives_truncation() {
        let mut avcc = vec![0, 0, 0, 3, 0x65, 1, 2, 0, 0, 0, 2, 0x41, 7];
        let hdr = join_nals(&[&[0x67, 1], &[0x68, 2]]);
        let out = avcc_to_annexb(&avcc, 4, &hdr, true);
        assert_eq!(nal_types(&out), vec![7, 8, 5, 1]);
        avcc.truncate(avcc.len() - 1); // second NAL cut short
        let out = avcc_to_annexb(&avcc, 4, &hdr, false);
        assert_eq!(nal_types(&out), vec![5]);
        assert!(avcc_to_annexb(&avcc, 0, &[], false).is_empty());
    }
}

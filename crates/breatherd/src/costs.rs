/// Nearest-rank 90th percentile; the caller passes the last 10 peaks.
pub fn p90(peaks: &[u64]) -> Option<u64> {
    if peaks.is_empty() {
        return None;
    }
    let mut sorted = peaks.to_vec();
    sorted.sort_unstable();
    let rank = (sorted.len() * 9).div_ceil(10);
    Some(sorted[rank - 1])
}

/// Nearest-rank median; the caller passes the last 10 durations.
pub fn p50(values: &[u64]) -> Option<u64> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    Some(sorted[values.len().div_ceil(2) - 1])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_is_none() {
        assert_eq!(p90(&[]), None);
    }

    #[test]
    fn ten_values() {
        assert_eq!(p90(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10]), Some(9));
    }

    #[test]
    fn single_value() {
        assert_eq!(p90(&[5]), Some(5));
    }

    #[test]
    fn unsorted_input() {
        assert_eq!(p90(&[10, 1, 9, 2, 8, 3, 7, 4, 6, 5]), Some(9));
    }

    #[test]
    fn p50_is_nearest_rank() {
        assert_eq!(p50(&[]), None);
        assert_eq!(p50(&[1, 2, 3, 4]), Some(2));
        assert_eq!(p50(&[9, 1, 5]), Some(5));
    }
}

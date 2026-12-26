use uuid::Uuid;

// Not from the clock: on macOS it ticks in whole microseconds, so its remainders repeat, and two calls in a row
// get the same moment.
fn number() -> u32 {
    return Uuid::new_v4().as_fields().0;
}

pub fn unit() -> f64 {
    return f64::from(number()) / (f64::from(u32::MAX) + 1.0);
}

pub fn index(len: usize) -> usize {
    return usize::try_from(number()).unwrap_or(0) % len.max(1);
}

pub fn index_but(len: usize, current: Option<usize>) -> usize {
    let Some(current) = current.filter(|_| len > 1) else { return index(len) };
    let index = index(len - 1);
    return index + usize::from(index >= current);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_choice_reaches_everything_but_the_current_one() {
        for (len, current) in [(2, Some(0)), (8, Some(3)), (10, Some(9)), (5, None)] {
            let mut seen: Vec<usize> = (0..1000).map(|_| index_but(len, current)).collect();
            seen.sort_unstable();
            seen.dedup();
            assert_eq!(seen, (0..len).filter(|index| Some(*index) != current).collect::<Vec<_>>());
        }
        assert_eq!((index_but(1, Some(0)), index_but(1, None), index(0)), (0, 0, 0), "the only one stays");
    }

    #[test]
    fn two_numbers_in_a_row_differ() {
        let pairs = (0..100).map(|_| (unit(), unit()));
        let apart = pairs.filter(|(left, right)| (left - right).abs() > 0.01).count();
        assert!(apart > 80, "{apart}");
        assert!((0..1000).map(|_| unit()).all(|value| (0.0..1.0).contains(&value)));
    }
}

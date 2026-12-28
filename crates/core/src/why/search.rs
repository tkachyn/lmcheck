//! Finds the few things out of many that make the difference (delta debugging).

/// Reduces `items`, for which `holds` is known to be true, to a part for which it is still true and of which nothing
/// can be left out. Stops early after `max_tests`, with the smallest part found so far. No part is tested twice.
pub(crate) fn minimise<T: Clone + PartialEq, E>(
    items: Vec<T>,
    max_tests: usize,
    mut holds: impl FnMut(&[T]) -> Result<bool, E>,
) -> Result<Vec<T>, E> {
    let mut items = items;
    let mut pieces = 2;
    let mut failed: Vec<Vec<T>> = Vec::new();
    let mut tests = 0;
    'smaller: while items.len() > 1 {
        let size = items.len().div_ceil(pieces);
        let count = items.len().div_ceil(size);
        // One piece alone, or everything except for one piece. For two pieces, these are the same.
        for keeps_piece in [true, false] {
            // A server has to read again everything behind the first change, so the last piece is the quickest to try.
            for index in (0..count).rev() {
                if count == 2 && !keeps_piece {
                    break;
                }
                let is_inside = |position: usize| (position / size == index) == keeps_piece;
                let part: Vec<T> = items
                    .iter()
                    .enumerate()
                    .filter(|(position, _)| is_inside(*position))
                    .map(|(_, item)| item.clone())
                    .collect();
                if failed.contains(&part) {
                    continue;
                }
                if tests >= max_tests {
                    return Ok(items);
                }
                tests += 1;
                if holds(&part)? {
                    items = part;
                    pieces = if keeps_piece { 2 } else { (pieces - 1).max(2) };
                    continue 'smaller;
                }
                failed.push(part);
            }
        }
        if size == 1 {
            break;
        }
        pieces = (pieces * 2).min(items.len());
    }
    Ok(items)
}

/// Finds one item that makes the difference while `without` it and `gone` are left out, but not while only `gone` is.
/// Whatever makes no difference is left out as well from then on, so every test is smaller than the one before. An item that
/// is found can be `divided` into smaller ones. Leaves the items without a difference in `gone`.
pub(crate) fn isolate<T: Clone, E>(
    items: Vec<T>,
    gone: &mut Vec<T>,
    divided: impl Fn(&T) -> Vec<T>,
    mut holds: impl FnMut(&[T]) -> Result<bool, E>,
) -> Result<Option<T>, E> {
    let mut rest = items;
    loop {
        if let [one] = rest.as_slice() {
            let smaller = divided(one);
            if smaller.len() < 2 {
                return Ok(rest.pop());
            }
            rest = smaller;
        }
        if rest.is_empty() {
            return Ok(None);
        }
        let last = rest.split_off(rest.len() / 2);
        let count = gone.len();
        gone.extend(last.iter().cloned());
        if holds(gone)? {
            gone.truncate(count);
            rest = last;
        }
    }
}

/// Whether `after` mistakes in `after_runs` answers are fewer than `before` in `before_runs` for a better reason than
/// luck: such a difference, or a larger one, would come up in less than 1 % of all cases if nothing had changed
/// (Fisher's exact test, one-sided). One search looks at many changes, so 5 % would name a harmless one too often.
pub(crate) fn is_fewer((before, before_runs): (u32, u32), (after, after_runs): (u32, u32)) -> bool {
    let mistakes = before + after;
    let runs = before_runs + after_runs;
    let ways = |total: u32, chosen: u32| -> f64 {
        if chosen > total {
            return 0.0;
        }
        (0..chosen).map(|step| f64::from(total - step) / f64::from(step + 1)).product()
    };
    let chance: f64 =
        (0..=after).map(|count| ways(after_runs, count) * ways(before_runs, mistakes - count)).sum();
    chance / ways(runs, mistakes) < 0.01
}

#[cfg(test)]
mod tests {
    use super::{is_fewer, minimise};

    fn search(needed: &[u32], count: u32, max_tests: usize) -> (Vec<u32>, usize) {
        let mut tests = 0;
        let found = minimise((0..count).collect(), max_tests, |part| {
            tests += 1;
            Ok::<_, ()>(needed.iter().all(|item| part.contains(item)))
        });
        (found.unwrap(), tests)
    }

    #[test]
    fn finds_what_makes_the_difference() {
        assert_eq!(search(&[37], 100, 1000).0, [37]);
        assert_eq!(search(&[3, 64, 99], 100, 1000).0, [3, 64, 99]);
        assert_eq!(search(&[0], 1, 1000), (vec![0], 0));
        assert_eq!(search(&[0, 1, 2], 3, 1000).0, [0, 1, 2]);
        assert!(search(&[37], 100, 1000).1 <= 14);
    }

    #[test]
    fn tests_no_part_twice() {
        let mut tested = Vec::new();
        let found = minimise((0..37).collect(), 1000, |part: &[u32]| {
            assert!(!tested.contains(&part.to_vec()), "{part:?} was tested twice");
            tested.push(part.to_vec());
            Ok::<_, ()>([12, 15, 18].iter().all(|item| part.contains(item)))
        });
        assert_eq!(found.unwrap(), [12, 15, 18]);
    }

    #[test]
    fn stops_after_the_allowed_number_of_tests() {
        let (found, tests) = search(&[1, 98], 100, 5);
        assert_eq!(tests, 5);
        assert!(found.contains(&1) && found.contains(&98));
    }

    #[test]
    fn a_small_difference_can_be_luck() {
        assert!(is_fewer((5, 5), (0, 5)));
        assert!(!is_fewer((5, 5), (1, 5)));
        assert!(is_fewer((5, 5), (2, 10)));
        assert!(!is_fewer((5, 5), (3, 10)));
        assert!(!is_fewer((4, 5), (0, 5)));
        assert!(is_fewer((6, 10), (0, 10)));
        assert!(!is_fewer((0, 5), (0, 5)));
        assert!(!is_fewer((3, 3), (0, 1)));
    }
}

//! The ranges of the connections: every byte once, whoever is faster.

use super::vectors::Random;
use crate::plan::{Next, Order, Pieces, Plan};

const MIB: u64 = 1 << 20;

fn fetch(next: Option<Next>) -> Order {
    match next {
        Some(Next::Fetch(order)) => order,
        other => panic!("{other:?}"),
    }
}

/// What is being written is only given to another connection when it is certain
/// that nobody else writes it.
#[test]
fn a_range_that_is_written_is_shared_with_an_answer() {
    let mut plan = Plan::new(Some(100 * MIB), true);
    let first = plan.first();
    // Nothing is written yet, so nobody has to be asked
    let second = fetch(plan.assign());
    assert_eq!((second.from, second.to), (50 * MIB, Some(100 * MIB)));
    assert_eq!(plan.write(first.id), Some((0, 50 * MIB)));
    assert_eq!(plan.write(second.id), Some((50 * MIB, 100 * MIB)));
    plan.advance(first.id, 10 * MIB);
    let id = second.id;
    let to = 75 * MIB;
    assert_eq!(plan.assign(), Some(Next::Shorten { id, to }));
    // One question at a time
    assert_eq!(plan.assign(), None);
    plan.shortened(id, to);
    let third = fetch(plan.assign());
    assert_eq!((third.from, third.to), (to, Some(100 * MIB)));
    // It was too fast for this one: all stays as it was, and is asked again
    plan.write(third.id);
    plan.advance(third.id, 20 * MIB);
    plan.advance(id, 20 * MIB);
    let id = first.id;
    let to = 30 * MIB;
    assert_eq!(plan.assign(), Some(Next::Shorten { id, to }));
    plan.advance(id, 25 * MIB);
    plan.shortened(id, 50 * MIB);
    let again = Next::Shorten { id, to: 43 * MIB };
    assert_eq!(plan.assign(), Some(again));
}

/// Connections at any speed, that break, are asked to end earlier and answer
/// when they like.
#[test]
fn every_byte_is_written_once() {
    for seed in 0..300 {
        let mut random = Random::new(seed);
        let size = 1 + random.below(60 * MIB as usize) as u64;
        let mut plan = Plan::new(Some(size), true);
        // Complete pieces stay complete, and no two write the same byte at a time
        let mut writing: Vec<(u32, u64, u64, u64)> = Vec::new();
        let mut asked: Option<(u32, u64)> = None;
        let mut waiting = vec![plan.first()];
        let mut done = vec![0_u8; size.div_ceil(4096) as usize];
        let mut steps = 0;
        while !plan.finished() {
            steps += 1;
            assert!(steps < 100_000, "{seed}");
            match random.below(6) {
                0 if writing.len() + waiting.len() < 4 => match plan.assign() {
                    Some(Next::Fetch(order)) => waiting.push(order),
                    Some(Next::Shorten { id, to }) => {
                        assert_eq!(asked.replace((id, to)), None);
                    }
                    None => {}
                },
                1 if !waiting.is_empty() => {
                    let order = waiting.swap_remove(random.below(waiting.len()));
                    let Some((from, to)) = plan.write(order.id) else {
                        plan.close(order.id);
                        continue;
                    };
                    assert_eq!(from, order.from);
                    for (_, start, at, end) in &writing {
                        assert!(to <= *start || *end <= from, "{seed}: {start} {at} {end}");
                    }
                    writing.push((order.id, from, from, to));
                }
                2 => {
                    if let Some((id, to)) = asked.take()
                        && let Some(one) = writing.iter_mut().find(|one| one.0 == id)
                    {
                        if to >= one.2 {
                            one.3 = to;
                        }
                        plan.shortened(id, one.3);
                    }
                }
                3 if random.below(20) == 0 && !writing.is_empty() => {
                    let one = writing.swap_remove(random.below(writing.len()));
                    asked = asked.filter(|(id, _)| *id != one.0);
                    plan.close(one.0);
                }
                _ if !writing.is_empty() => {
                    let i = random.below(writing.len());
                    let one = &mut writing[i];
                    let bytes = random.below(2 * MIB as usize) as u64;
                    let bytes = bytes.min(one.3 - one.2);
                    for block in one.2.div_ceil(4096)..(one.2 + bytes) / 4096 {
                        done[block as usize] = 1;
                    }
                    one.2 += bytes;
                    plan.advance(one.0, bytes);
                    if one.2 == one.3 {
                        assert!(plan.end_of_stream(one.0));
                        let id = one.0;
                        plan.close(id);
                        writing.swap_remove(i);
                        asked = asked.filter(|(other, _)| *other != id);
                    }
                }
                _ => {}
            }
        }
        assert_eq!(plan.completed(), size);
    }
}

#[test]
fn sizes_nobody_knows() {
    let mut plan = Plan::new(None, false);
    let first = plan.first();
    assert_eq!((first.from, first.to), (0, None));
    assert_eq!(plan.assign(), None);
    assert_eq!(plan.write(first.id), Some((0, 1 << 44)));
    plan.advance(first.id, 123);
    assert!(!plan.finished());
    assert!(plan.end_of_stream(first.id));
    assert_eq!((plan.finished(), plan.size()), (true, Some(123)));
}

/// What was there when it was last recorded is not fetched again.
#[test]
fn what_is_left_of_a_file() {
    let mut pieces = Pieces::new(20 * MIB);
    for i in [0, 1, 2, 5, 19] {
        pieces.set(i);
    }
    let mut plan = Plan::resumed(pieces);
    let one = fetch(plan.assign());
    assert_eq!((one.from, one.to), (3 * MIB, Some(5 * MIB)));
    let two = fetch(plan.assign());
    assert_eq!((two.from, two.to), (6 * MIB, Some(19 * MIB)));
}

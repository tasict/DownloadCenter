//! The order of names, compared with the 1.x daemon.

#![allow(clippy::unwrap_used)]

mod vectors;

use std::cmp::Ordering;
use std::time::Instant;

use dcd_compat::text::{lossy, natural_order};
use vectors::{bytes, cases, damaged, value};

#[test]
fn natural_order_of_the_vectors() {
    for case in cases("natural-order") {
        let output = case.output.unwrap();
        if let Some(list) = case.input.get("sort") {
            let mut list: Vec<_> = list.as_array().unwrap().iter().map(bytes).collect();
            list.sort_by(natural_order);
            let sorted: Vec<_> = list.iter().map(|name| value(name)).collect();
            assert_eq!(serde_json::Value::from(sorted), output, "{}", case.name);
            continue;
        }
        let order = natural_order(&bytes(&case.input["a"]), &bytes(&case.input["b"]));
        assert_eq!(output["less"], order == Ordering::Less, "{}", case.name);
        assert_eq!(
            output["greater"],
            order == Ordering::Greater,
            "{}",
            case.name
        );
    }
}

/// Sorting needs an order that does not contradict itself.
#[test]
fn natural_order_is_an_order() {
    let mut names = Vec::new();
    for case in cases("natural-order") {
        for key in ["a", "b"] {
            names.extend(case.input.get(key).map(bytes));
        }
    }
    let mut list = Vec::new();
    damaged(&names, 150, |name| list.push(name.to_vec()));
    for a in &list {
        for b in &list {
            let order = natural_order(a, b);
            assert_eq!(order, natural_order(b, a).reverse());
            assert_eq!(order.is_eq(), a == b);
            for c in &list {
                if order.is_lt() && natural_order(b, c).is_lt() {
                    assert!(natural_order(a, c).is_lt(), "{a:?} {b:?} {c:?}");
                }
            }
        }
    }
}

#[test]
fn long_names_take_linear_time() {
    let started = Instant::now();
    for unit in ["a", "0", "9", "a0", "0a", "\u{e9}", "\u{130}"] {
        let a = unit.repeat((2 << 20) / unit.len());
        let b = a.clone() + "1";
        assert!(natural_order(&a, &b).is_lt());
    }
    let broken = vec![0xe5; 2 << 20];
    assert_eq!(lossy(&broken).len(), 6 << 20);
    assert!(started.elapsed().as_secs() < 30, "{:?}", started.elapsed());
}

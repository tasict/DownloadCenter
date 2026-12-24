//! From what the core asks for to what dc-bt is asked for.

use dcd_torrent::Torrent;
use serde_json::json;

use crate::request::{Facts, goal, rate};
use crate::wire::Summary;

pub fn summary(files: u64) -> Summary {
    Summary {
        files,
        size: 1000,
        pieces: 1,
        piece_length: 16384,
        private: false,
    }
}

/// Those of a torrent with so many files.
pub fn facts(files: u64) -> Facts {
    Facts::blank(&summary(files))
}

#[test]
fn choices_of_files() {
    let all = facts(4);
    let choose = |select: Option<&[i64]>, levels: &[(i64, i64)]| {
        let choice = all.choice(select, &levels.iter().copied().collect());
        choice.map(|choice| choice.digits().to_owned())
    };
    let is = |digits: &str| Ok(digits.to_owned());
    assert_eq!(choose(None, &[]), is("4444"));
    assert_eq!(choose(Some(&[1, 3]), &[]), is("0404"));
    // A plain choice of files says 1 for each of them
    assert_eq!(choose(Some(&[1, 3]), &[(1, 1), (3, 1)]), is("0404"));
    assert_eq!(choose(Some(&[1, 3]), &[(1, 7), (3, 1)]), is("0701"));
    assert_eq!(choose(None, &[(0, 99), (2, 0), (3, -1)]), is("7444"));
    assert_eq!(choose(Some(&[2, 4, -1, i64::MAX]), &[]), is("0040"));
    for nothing in [&[][..], &[4], &[-1]] {
        let why = choose(Some(nothing), &[]).unwrap_err().to_string();
        assert_eq!(why, "at least one file must be selected");
    }
    let choice = all.choice(Some(&[0, 3]), &[].into()).unwrap();
    assert_eq!(choice.wanted().collect::<Vec<_>>(), [0, 3]);
    assert_eq!((choice.priority(3), choice.priority(9)), (4, 0));
    assert_eq!(all.in_short(&choice), "4004");
    assert_eq!(all.in_short(&all.everything()), "all");
    assert!(!all.is_same(&choice, &all.everything()));
    assert!(!all.is_same(&choice, &facts(3).everything()));
}

/// Files that only fill up a piece are never wanted, and make no difference.
#[test]
fn padding() {
    let info = [
        &b"d4:infod5:filesl"[..],
        b"d6:lengthi16000e4:pathl5:a.mkvee",
        b"d4:attr1:p6:lengthi384e4:pathl4:.pad3:384ee",
        b"d6:lengthi100e4:pathl5:b.mkvee",
        b"e4:name5:Movie12:piece lengthi16384e6:pieces40:",
        &[b'x'; 40],
        b"ee",
    ];
    let facts = Facts::of(&Torrent::parse(info.concat()).unwrap());
    let choice = facts.choice(Some(&[0, 1, 2]), &[].into()).unwrap();
    assert_eq!(choice.digits(), "404");
    assert!(facts.choice(Some(&[1]), &[].into()).is_err());
    let read = Summary {
        files: 3,
        size: 16484,
        pieces: 2,
        piece_length: 16384,
        private: false,
    };
    assert!(facts.fit(&read));
    // Before anybody knew that it is padding
    let blind = Facts::blank(&read);
    assert!(facts.is_same(&choice, &blind.everything()));
    for other in [
        Summary { files: 2, ..read },
        Summary {
            size: 16485,
            ..read
        },
        Summary { pieces: 1, ..read },
        Summary {
            piece_length: 32768,
            ..read
        },
    ] {
        assert!(!facts.fit(&other));
    }
}

#[test]
fn rates_and_goals() {
    let rates = [-5, 0, 1000, 1 << 40].map(rate);
    assert_eq!(rates, [0, 0, 1000, i64::from(i32::MAX)]);
    let goal = |ratio, minutes| serde_json::to_value(goal(ratio, minutes)).unwrap();
    assert_eq!(goal(1.5, 60), json!({"ratio": 1_500_000, "minutes": 60}));
    assert_eq!(goal(0.0, 0), json!({"ratio": 0, "minutes": 0}));
    assert_eq!(goal(0.0000004, 0), json!({"ratio": 0, "minutes": 0}));
    assert_eq!(goal(f64::NAN, 0), json!({"ratio": 0, "minutes": 0}));
    let most = json!({"ratio": (1i64 << 53) - 1, "minutes": i32::MAX});
    assert_eq!(goal(f64::INFINITY, i64::MAX), most);
    assert_eq!(goal(2.0, -1), json!("none"));
}

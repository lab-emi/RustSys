// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: 2026 RustSys contributors

use std::time::Instant;

use super::{CheckOptions, CheckReport, Mismatch, Stop, Verdict};

// CHECK-REQ-0001, CHECK-REQ-0002: a check that stops early reports an input error, an
// internal failure (exit status 2, not 1) or the budget that ran out; a difference found
// before the budget ran out still decides.
#[test]
fn stopped_reports() {
    let opts = CheckOptions {
        after_reset: vec![("rn".into(), false)],
        ..CheckOptions::default()
    };
    let t0 = Instant::now();
    let port = Mismatch {
        kind: "ports".into(),
        name: "z".into(),
        counterexample: vec![],
    };
    let r = CheckReport::stopped(Stop::Error("bad".into()), vec![], &opts, t0);
    assert_eq!((r.verdict, r.internal_error), (Verdict::Error, false));
    assert_eq!(r.errors, ["bad"]);
    let r = CheckReport::stopped(Stop::Internal("internal: x".into()), vec![], &opts, t0);
    assert_eq!((r.verdict, r.internal_error), (Verdict::Error, true));
    let r = CheckReport::stopped(Stop::Undecided("limit".into()), vec![], &opts, t0);
    assert_eq!(r.verdict, Verdict::Undecided);
    assert!(r.errors.is_empty() && r.undecided == ["limit"]);
    let r = CheckReport::stopped(Stop::Undecided("limit".into()), vec![port], &opts, t0);
    assert_eq!(r.verdict, Verdict::NotEquivalent);
    assert!(r.mismatches.len() == 1 && r.undecided == ["limit"]);
    assert_eq!(r.after_reset, opts.after_reset);
    let json = serde_json::to_value(&r).expect("json");
    assert_eq!(json["internal_error"], false);
}

// CHECK-REQ-0002, CHECK-REQ-0081: the JSON spelling of every verdict is `as_str`, and the
// spelling `refinement` of format version 1 still reads.
#[test]
fn verdict_spelling() {
    for v in Verdict::ALL {
        assert_eq!(serde_json::to_value(v).unwrap(), v.as_str());
        assert_eq!(
            serde_json::from_value::<Verdict>(v.as_str().into()).unwrap(),
            v
        );
    }
    assert_eq!(
        serde_json::from_str::<Verdict>("\"refinement\"").unwrap(),
        Verdict::InitialStateRefinement
    );
}

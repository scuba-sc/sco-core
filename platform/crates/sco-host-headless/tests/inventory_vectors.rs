// SPDX-License-Identifier: GPL-3.0-only
#![cfg(all(feature = "conformance", feature = "synthetic"))]

use sco_conformance::{inventory, inventory_second_seed, CaseResult};
use sco_host_headless::conformance_host;
use sco_sim::{Inventory, COMPARISON_SEED, SECOND_SEED};

fn passed(cases: &[CaseResult]) {
    for case in cases {
        assert!(case.pass, "{}: {}", case.id, case.detail);
    }
}

#[test]
fn fixed_and_matching_seed_agree_through_checked_public_dispatch() {
    let fixed = inventory(|contract| conformance_host(Box::new(Inventory::fixture()), contract));
    let seeded = inventory(|contract| {
        conformance_host(Box::new(Inventory::seeded(COMPARISON_SEED)), contract)
    });
    passed(&fixed);
    passed(&seeded);
    assert_eq!(fixed, seeded);
}

#[test]
fn full_width_second_seed_uses_an_independent_oracle() {
    let case = inventory_second_seed(|contract, seed| {
        conformance_host(Box::new(Inventory::seeded(seed)), contract)
    });
    passed(&[case]);
}

#[test]
fn fixture_identities_bind_exact_public_state_not_provider_name() {
    let fixed = Inventory::fixture();
    let common = Inventory::seeded(COMPARISON_SEED);
    let other = Inventory::seeded(SECOND_SEED);
    let expected = "1f30c87f8eab7d6877af4d526f36a646fbce7c084bee48a1a102b609b2987ef9";
    assert_eq!(fixed.initial_state_digest(), expected);
    assert_eq!(common.initial_state_digest(), expected);
    assert_ne!(other.initial_state_digest(), expected);
    assert_eq!(fixed.seed(), None);
    assert_eq!(other.seed(), Some(9_007_199_254_740_993));
    assert_eq!(fixed.recipe_id(), "inventory-fixed-v1");
    assert_eq!(common.recipe_id(), "inventory-splitmix64-v1");
}

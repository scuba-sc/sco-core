// SPDX-License-Identifier: GPL-3.0-only
#![cfg(all(feature = "conformance", feature = "synthetic"))]

use sco_conformance::kv;
use sco_host_headless::conformance_host;
use sco_services::{Kv, KvStore};

#[test]
fn kv_scopes_data_to_authenticated_package_and_enforces_public_limits() {
    let store = KvStore::default();
    let cases = kv(
        |contract| conformance_host(Box::new(Kv::new()), contract),
        |contract| conformance_host(Box::new(Kv::with_store(store.clone())), contract),
    );
    for case in cases {
        assert!(case.pass, "{}: {}", case.id, case.detail);
    }
}

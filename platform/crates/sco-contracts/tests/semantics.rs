// SPDX-License-Identifier: GPL-3.0-only
use sco_contracts::*;

#[test]
fn negotiated_provider_results_preserve_lookup_copy_and_storage_distinctions() {
    // A returned code outside this set faults a provider, not just this request. In particular
    // a size probe must not fault either provider, and a bogus short-buffer result from a
    // scalar count, close or mutation must not be accepted as a normal size negotiation.
    fn methods(contract: &Contract, code: ResultCode) -> Vec<&'static str> {
        contract
            .methods
            .iter()
            .filter(|m| m.results.contains(&code))
            .map(|m| m.id)
            .collect()
    }
    assert_eq!(methods(&KV, BUFFER_TOO_SMALL), ["get"]);
    assert_eq!(methods(&INVENTORY, BUFFER_TOO_SMALL), ["read"]);
    assert_eq!(methods(&KV, NOT_FOUND), ["get", "delete"]);
    assert_eq!(methods(&INVENTORY, NOT_FOUND), ["open", "read"]);
    assert_eq!(methods(&KV, FAILED), ["get", "set", "delete"]);
    assert_eq!(methods(&INVENTORY, FAILED), ["open"]);
    for contract in [&KV, &INVENTORY] {
        for code in [CAPABILITY_MISSING, CANCELLED, 15, u32::MAX] {
            assert!(
                methods(contract, code).is_empty(),
                "{} accepted provider result {code}",
                contract.id
            );
        }
        assert!(contract
            .methods
            .iter()
            .all(|m| m.results.contains(&RETIRED) && m.results.contains(&EXTENSION_FAILED)));
    }
}

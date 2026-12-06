// SPDX-License-Identifier: GPL-3.0-only
use sco_contracts::InterfaceVersion;

fn main() {
    let version = InterfaceVersion::new(2, 0).expect("valid interface version");
    assert_eq!(version.parts(), (2, 0));
    assert!(InterfaceVersion::new(0, 0).is_none());
    println!("2.0 read back; 0.0 refused");
}

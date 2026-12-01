// SPDX-License-Identifier: GPL-3.0-only
//! The normalised scaffold request shared by the renderers (`s` in `sdk/tools/sco-new-plugin.py`).

/// The service the menu owns when a menu is requested.
pub const WIDGETS: &str = "sco.widgets";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    C,
    Cpp,
    Csharp,
    Lua,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Service {
    pub name: String,
    pub major: u32,
    pub minor: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spec {
    pub id: String,
    pub lang: Lang,
    pub with_menu: bool,
    pub services: Vec<Service>,
    pub name: String,
    pub author: String,
}

/// `class_name(pid)`: the id's words joined in upper camel case, prefixed with `Plugin` when the
/// result does not start with a letter. An id holds only `a-z`, `0-9` and `_`.
pub fn class_name(pid: &str) -> String {
    let mut words = String::with_capacity(pid.len() + 6);
    for word in pid.split('_') {
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            words.push(first.to_ascii_uppercase());
            words.push_str(chars.as_str());
        }
    }
    if words.starts_with(|c: char| c.is_ascii_alphabetic()) {
        words
    } else {
        format!("Plugin{words}")
    }
}

/// `version_hex(major, minor)`: the packed version as the C literal `0xMMMMmmmmu`.
pub fn version_hex(major: u32, minor: u32) -> String {
    format!("0x{:08x}u", (major << 16) | minor)
}

/// `lookups(s)`: the services to look up generically; `sco.widgets` belongs to the menu when a
/// menu is requested.
pub fn lookups(s: &Spec) -> Vec<&Service> {
    s.services
        .iter()
        .filter(|service| !(s.with_menu && service.name == WIDGETS))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers_match_the_python_generator() {
        assert_eq!(class_name("my_first_plugin"), "MyFirstPlugin");
        assert_eq!(class_name("9lives"), "Plugin9lives");
        assert_eq!(class_name("_x"), "X");
        assert_eq!(class_name("___"), "Plugin");
        assert_eq!(version_hex(1, 0), "0x00010000u");
        assert_eq!(version_hex(65535, 65535), "0xffffffffu");
        let spec = Spec {
            id: "demo".to_owned(),
            lang: Lang::C,
            with_menu: true,
            services: vec![
                Service {
                    name: WIDGETS.to_owned(),
                    major: 1,
                    minor: 0,
                },
                Service {
                    name: "sco.log".to_owned(),
                    major: 1,
                    minor: 2,
                },
            ],
            name: "Demo".to_owned(),
            author: "you".to_owned(),
        };
        assert_eq!(lookups(&spec).len(), 1);
        assert_eq!(
            lookups(&Spec {
                with_menu: false,
                ..spec
            })
            .len(),
            2
        );
    }
}

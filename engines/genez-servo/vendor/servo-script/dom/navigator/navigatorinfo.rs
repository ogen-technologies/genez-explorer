/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use crate::dom::bindings::str::DOMString;
use servo_config::pref;

fn platform(default: &'static str) -> DOMString {
    let configured = pref!(genez_identity_platform);
    if configured.is_empty() {
        DOMString::from_static(default)
    } else {
        DOMString::from(configured)
    }
}

#[expect(non_snake_case)]
pub(crate) fn Product() -> DOMString {
    DOMString::from_static("Gecko")
}

#[expect(non_snake_case)]
pub(crate) fn ProductSub() -> DOMString {
    DOMString::from_static("20100101")
}

#[expect(non_snake_case)]
pub(crate) fn Vendor() -> DOMString {
    DOMString::new()
}

#[expect(non_snake_case)]
pub(crate) fn VendorSub() -> DOMString {
    DOMString::new()
}

#[expect(non_snake_case)]
pub(crate) fn TaintEnabled() -> bool {
    false
}

#[expect(non_snake_case)]
pub(crate) fn AppName() -> DOMString {
    DOMString::from_static("Netscape") // Like Gecko/Webkit
}

#[expect(non_snake_case)]
pub(crate) fn AppCodeName() -> DOMString {
    DOMString::from_static("Mozilla")
}

#[expect(non_snake_case)]
#[cfg(target_os = "windows")]
pub(crate) fn Platform() -> DOMString {
    platform("Win32")
}

#[expect(non_snake_case)]
#[cfg(any(target_os = "android", target_os = "linux", target_os = "freebsd"))]
pub(crate) fn Platform() -> DOMString {
    platform("Linux")
}

#[expect(non_snake_case)]
#[cfg(target_os = "macos")]
pub(crate) fn Platform() -> DOMString {
    platform("Mac")
}

#[expect(non_snake_case)]
#[cfg(target_os = "ios")]
pub(crate) fn Platform() -> DOMString {
    platform("iOS")
}

#[expect(non_snake_case)]
pub(crate) fn UserAgent(user_agent: &str) -> DOMString {
    DOMString::from(user_agent)
}

#[expect(non_snake_case)]
pub(crate) fn AppVersion() -> DOMString {
    DOMString::from_static("4.0")
}

#[expect(non_snake_case)]
pub(crate) fn Language() -> DOMString {
    let configured = pref!(genez_identity_languages);
    if configured.is_empty() {
        DOMString::from(net_traits::get_current_locale().0.clone())
    } else {
        DOMString::from(configured.split(',').next().unwrap_or("en-US"))
    }
}

#[expect(non_snake_case)]
pub(crate) fn Languages() -> Vec<DOMString> {
    let configured = pref!(genez_identity_languages);
    if configured.is_empty() {
        vec![Language()]
    } else {
        configured.split(',').map(DOMString::from).collect()
    }
}

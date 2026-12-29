/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! HTMLAllCollection is the only proxy with [[IsHTMLDDA]] and [[Call]].
//! Keep SpiderMonkey's normal DOM proxy layout, GC hooks and reserved slot.
use js::jsapi::{
    JSCLASS_DELAY_METADATA_BUILDER, JSCLASS_EMULATES_UNDEFINED, JSCLASS_IS_PROXY,
    JSCLASS_RESERVED_SLOTS_SHIFT, JSClass_NON_NATIVE, ProxyClassExtension, ProxyClassOps,
    ProxyObjectOps,
};

use crate::codegen::GenericBindings::HTMLAllCollectionBinding::HTMLAllCollectionMethods;
use crate::conversions::root_from_object;
use crate::import::module::*;

pub(crate) static CLASS: JSClass = JSClass {
    name: c"HTMLAllCollection".as_ptr(),
    flags: JSClass_NON_NATIVE
        | JSCLASS_IS_PROXY
        | JSCLASS_EMULATES_UNDEFINED
        | JSCLASS_DELAY_METADATA_BUILDER
        | (1 << JSCLASS_RESERVED_SLOTS_SHIFT),
    cOps: unsafe { &ProxyClassOps },
    spec: ptr::null(),
    ext: unsafe { &ProxyClassExtension },
    oOps: unsafe { &ProxyObjectOps },
};

pub(crate) unsafe extern "C" fn is_callable(_: *mut JSObject) -> bool {
    true
}

/// <https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#HTMLAllCollection-call>
pub(crate) unsafe extern "C" fn call<D: DomTypes>(
    cx: *mut RawJSContext,
    proxy: RawHandleObject,
    args: *const CallArgs,
) -> bool {
    let mut ok = false;
    // SAFETY: SpiderMonkey roots the proxy and argument vector for the entire
    // trap. Root the collection before ToString, which may re-enter script.
    wrap_panic(&mut || unsafe {
        let mut cx = JSContext::from_ptr(NonNull::new(cx).unwrap());
        let cx = &mut cx;
        let Ok(collection) = root_from_object::<D::HTMLAllCollection>(cx, proxy.get()) else {
            throw_type_error(cx, c"Invalid HTMLAllCollection receiver");
            return;
        };
        let args = &*args;
        let arg = HandleValue::from_raw(args.get(0));
        let key: Option<DOMString> = if arg.get().is_undefined() {
            None
        } else {
            match FromJSValConvertible::from_jsval(cx, arg, StringificationBehavior::Default) {
                Ok(ConversionResult::Success(key)) => Some(key),
                Ok(ConversionResult::Failure(error)) => {
                    throw_type_error(cx, error.as_ref());
                    return;
                }
                Err(()) => return,
            }
        };
        let result = collection.Item(cx, key);
        result.to_jsval(cx, MutableHandleValue::from_raw(args.rval()));
        ok = true;
    });
    ok
}

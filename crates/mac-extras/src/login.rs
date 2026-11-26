//! "Open at login" through `SMAppService.mainAppService` (macOS 13+).
//!
//! Only meaningful from the bundled Kite.app. Note: macOS happily registers a bare binary too
//! (tested: `cargo run` → status Enabled), which would leave a dev build in Login Items, so
//! `set(true)` refuses unless the process runs from a `.app` bundle. Unregistering is always
//! allowed. macOS keeps a disabled Background Task Management record after unregistering.

use std::sync::OnceLock;

use anyhow::{Result, anyhow, bail};
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyClass, AnyObject};
use objc2::msg_send;
use objc2_foundation::{NSBundle, NSError};

use crate::ffi::{RTLD_LAZY, dlopen};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginItemStatus {
    NotRegistered,
    Enabled,
    /// Registered, but the user must approve it in System Settings → General → Login Items.
    RequiresApproval,
    /// macOS can't find a service for this process (e.g. not running from an app bundle).
    NotFound,
    /// SMAppService is unavailable (macOS < 13) or returned an unknown value.
    Unavailable,
}

fn sm_app_service_class() -> Option<&'static AnyClass> {
    static LOADED: OnceLock<bool> = OnceLock::new();
    LOADED.get_or_init(|| {
        let path = c"/System/Library/Frameworks/ServiceManagement.framework/ServiceManagement";
        // SAFETY: loading a system framework; the handle is intentionally kept for the process.
        !unsafe { dlopen(path.as_ptr(), RTLD_LAZY) }.is_null()
    });
    AnyClass::get(c"SMAppService")
}

fn main_app_service() -> Option<Retained<AnyObject>> {
    let cls = sm_app_service_class()?;
    // SAFETY: +[SMAppService mainAppService] returns an autoreleased SMAppService (never nil).
    let svc: Option<Retained<AnyObject>> = unsafe { msg_send![cls, mainAppService] };
    svc
}

pub fn status() -> LoginItemStatus {
    autoreleasepool(|_| {
        let Some(svc) = main_app_service() else { return LoginItemStatus::Unavailable };
        // SAFETY: -[SMAppService status] returns SMAppServiceStatus (NSInteger).
        let st: isize = unsafe { msg_send![&*svc, status] };
        match st {
            0 => LoginItemStatus::NotRegistered,
            1 => LoginItemStatus::Enabled,
            2 => LoginItemStatus::RequiresApproval,
            3 => LoginItemStatus::NotFound,
            _ => LoginItemStatus::Unavailable,
        }
    })
}

/// Running from `Something.app` with a bundle identifier?
pub fn running_from_app_bundle() -> bool {
    autoreleasepool(|_| {
        let b = NSBundle::mainBundle();
        b.bundleIdentifier().is_some() && b.bundlePath().to_string().ends_with(".app")
    })
}

fn describe(e: &NSError) -> String {
    format!("{} (domain {}, code {})", e.localizedDescription(), e.domain(), e.code())
}

pub fn set(on: bool) -> Result<()> {
    autoreleasepool(|_| {
        if on && !running_from_app_bundle() {
            bail!("not running from Kite.app; refusing to register a bare binary as a login item");
        }
        let svc = main_app_service().ok_or_else(|| anyhow!("SMAppService needs macOS 13 or later"))?;
        let before = status();
        match (on, before) {
            (true, LoginItemStatus::Enabled) => return Ok(()),
            (false, LoginItemStatus::NotRegistered | LoginItemStatus::NotFound) => return Ok(()),
            _ => {}
        }
        // SAFETY: both selectors take an NSError** and return BOOL; objc2's `_` maps that to Result.
        let res: Result<(), Retained<NSError>> = if on {
            unsafe { msg_send![&*svc, registerAndReturnError: _] }
        } else {
            unsafe { msg_send![&*svc, unregisterAndReturnError: _] }
        };
        match res {
            Ok(()) => {
                if on && status() == LoginItemStatus::RequiresApproval {
                    bail!("registered, but macOS needs approval in System Settings → General → Login Items");
                }
                Ok(())
            }
            Err(e) => bail!("SMAppService {} failed: {}", if on { "register" } else { "unregister" }, describe(&e)),
        }
    })
}

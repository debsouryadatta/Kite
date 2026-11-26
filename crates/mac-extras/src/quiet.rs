//! "Should Kite stay quiet?" signals: microphone in use by someone else (call), screen
//! sharing (window heuristics), and Focus.

use std::ffi::c_void;

use crate::ffi::*;

// ---- Microphone (CoreAudio) ------------------------------------------------------------------

fn addr(selector: u32) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress { selector, scope: kAudioObjectPropertyScopeGlobal, element: kAudioObjectPropertyElementMain }
}

fn get_u32(obj: AudioObjectID, selector: u32) -> Option<u32> {
    let a = addr(selector);
    let mut v: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    let st = unsafe {
        AudioObjectGetPropertyData(obj, &a, 0, std::ptr::null(), &mut size, &mut v as *mut u32 as *mut c_void)
    };
    (st == 0 && size as usize == std::mem::size_of::<u32>()).then_some(v)
}

fn get_cfstring(obj: AudioObjectID, selector: u32) -> Option<String> {
    let a = addr(selector);
    let mut v: CFTypeRef = std::ptr::null();
    let mut size = std::mem::size_of::<CFTypeRef>() as u32;
    let st = unsafe {
        AudioObjectGetPropertyData(obj, &a, 0, std::ptr::null(), &mut size, &mut v as *mut CFTypeRef as *mut c_void)
    };
    // CoreAudio hands out CFString properties retained (+1): the caller releases.
    let owned = Cf::owned(v)?;
    if st != 0 {
        return None;
    }
    cfstring_to_string(owned.as_ptr())
}

fn get_u32_list(obj: AudioObjectID, selector: u32) -> Option<Vec<u32>> {
    let a = addr(selector);
    if unsafe { AudioObjectHasProperty(obj, &a) } == 0 {
        return None;
    }
    let mut size: u32 = 0;
    if unsafe { AudioObjectGetPropertyDataSize(obj, &a, 0, std::ptr::null(), &mut size) } != 0 {
        return None;
    }
    let n = size as usize / std::mem::size_of::<u32>();
    let mut out = vec![0u32; n];
    if n == 0 {
        return Some(out);
    }
    let mut io = (n * std::mem::size_of::<u32>()) as u32;
    let st = unsafe { AudioObjectGetPropertyData(obj, &a, 0, std::ptr::null(), &mut io, out.as_mut_ptr() as *mut c_void) };
    if st != 0 {
        return None;
    }
    out.truncate(io as usize / std::mem::size_of::<u32>());
    Some(out)
}

/// A process that has audio input running (macOS 14+ process objects).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct MicUser {
    pub pid: i32,
    pub bundle_id: Option<String>,
}

/// Processes with input running right now, or `None` when the per-process API is missing.
pub fn mic_users() -> Option<Vec<MicUser>> {
    let objs = get_u32_list(kAudioObjectSystemObject, kAudioHardwarePropertyProcessObjectList)?;
    let mut users = Vec::new();
    for o in objs {
        if get_u32(o, kAudioProcessPropertyIsRunningInput).unwrap_or(0) == 0 {
            continue;
        }
        let pid = get_u32(o, kAudioProcessPropertyPID).map(|p| p as i32).unwrap_or(-1);
        users.push(MicUser { pid, bundle_id: get_cfstring(o, kAudioProcessPropertyBundleID) });
    }
    Some(users)
}

/// Default input device is running for some process (any process, including ours).
pub fn default_input_running() -> bool {
    let Some(dev) = get_u32(kAudioObjectSystemObject, kAudioHardwarePropertyDefaultInputDevice) else { return false };
    if dev == kAudioObjectUnknown {
        return false;
    }
    get_u32(dev, kAudioDevicePropertyDeviceIsRunningSomewhere).unwrap_or(0) != 0
}

/// Processes that keep the mic open without being a call: Siri / dictation / Sound
/// Recognition listeners, and music apps that hold input open whenever they run.
const NOT_A_CALL: &[&str] = &[
    "com.apple.corespeechd",
    "com.apple.assistantd",
    "com.apple.Siri",
    "com.apple.SiriNCService",
    "com.apple.accessibility.heard",
    "com.apple.SpeechRecognitionCore.speechrecognitiond",
    "com.apple.SpeechRecognitionCore.brokerd",
    "com.apple.speech.speechsynthesisd",
    "com.apple.logic10",
    "com.apple.garageband10",
    "com.apple.mainstage3",
    "com.ableton.live",
    "com.rogueamoeba.audiohijack",
    "com.rogueamoeba.Piezo",
];

pub(crate) fn is_call_mic_user(u: &MicUser, own_pid: i32) -> bool {
    if u.pid == own_pid {
        return false;
    }
    match &u.bundle_id {
        Some(b) => !NOT_A_CALL.iter().any(|x| b.eq_ignore_ascii_case(x)),
        None => true,
    }
}

// ---- Call apps ---------------------------------------------------------------------------------

const CALL_BUNDLES: &[&str] = &[
    "com.apple.FaceTime",
    "us.zoom.xos",
    "com.microsoft.teams",
    "com.microsoft.teams2",
    "com.cisco.webexmeetingsapp",
    "Cisco-Systems.Spark",
    "com.webex.meetingmanager",
    "com.hnc.Discord",
    "com.skype.skype",
    "com.apple.TelephonyUtilities", // Continuity calls (callservicesd UI)
];

/// Chat apps that are only "on a call" when a huddle window is showing.
const HUDDLE_APPS: &[&str] = &["com.tinyspeck.slackmacgap"];

const BROWSERS: &[&str] = &[
    "com.google.Chrome",
    "com.google.Chrome.beta",
    "com.google.Chrome.canary",
    "com.apple.Safari",
    "com.microsoft.edgemac",
    "com.brave.Browser",
    "company.thebrowser.Browser",
    "org.mozilla.firefox",
    "com.vivaldi.Vivaldi",
    "com.operasoftware.Opera",
];

/// Is `bundle` a call app (or a browser showing a meeting tab, judged by `window_titles`)?
pub fn is_call_app(bundle: &str, window_titles: &[&str]) -> bool {
    if CALL_BUNDLES.iter().any(|b| b.eq_ignore_ascii_case(bundle)) {
        return true;
    }
    if HUDDLE_APPS.iter().any(|b| b.eq_ignore_ascii_case(bundle)) {
        return window_titles.iter().any(|t| t.to_lowercase().contains("huddle"));
    }
    BROWSERS.iter().any(|b| b.eq_ignore_ascii_case(bundle)) && window_titles.iter().any(|t| is_meeting_title(t))
}

pub(crate) fn is_meeting_title(title: &str) -> bool {
    let t = title.to_lowercase();
    t.starts_with("meet - ")
        || t.starts_with("meet – ")
        || t.contains("google meet")
        || t.contains("zoom meeting")
        || (t.contains("| microsoft teams") && (t.contains("meeting") || t.contains("call")))
        || t.contains("whereby")
        || t.contains("jitsi meet")
}

// ---- Windows -------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Win {
    pub owner: String,
    pub pid: i32,
    pub title: String,
    pub layer: i64,
}

/// On-screen windows (titles are empty without Screen Recording permission).
pub fn windows() -> Vec<Win> {
    let mut out = Vec::new();
    let Some(list) = Cf::owned(unsafe {
        CGWindowListCopyWindowInfo(kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements, 0)
    }) else {
        return out;
    };
    unsafe {
        let n = CFArrayGetCount(list.as_ptr());
        for i in 0..n {
            let d = CFArrayGetValueAtIndex(list.as_ptr(), i);
            out.push(Win {
                owner: cfstring_to_string(dict_get(d, kCGWindowOwnerName)).unwrap_or_default(),
                pid: cfnumber_to_i64(dict_get(d, kCGWindowOwnerPID)).unwrap_or(-1) as i32,
                title: cfstring_to_string(dict_get(d, kCGWindowName)).unwrap_or_default(),
                layer: cfnumber_to_i64(dict_get(d, kCGWindowLayer)).unwrap_or(0),
            });
        }
    }
    out
}

/// Window-based screen-share heuristic: the "you are sharing" toolbars that meeting apps and
/// browsers put on screen while sharing. Needs window titles (Screen Recording permission).
pub fn is_share_indicator(owner: &str, title: &str) -> bool {
    let o = owner.to_lowercase();
    let t = title.to_lowercase();
    if t.is_empty() {
        return false;
    }
    // Chromium browsers: "meet.google.com is sharing your screen." / "… is sharing a window."
    if t.contains("is sharing your screen") || t.contains("is sharing a window") || t.contains("is sharing your entire screen") {
        return true;
    }
    if o.contains("zoom") {
        return t.contains("share toolbar") || t.contains("share statusbar") || t.contains("you are screen sharing");
    }
    if o.contains("teams") {
        return t.contains("sharing control bar") || t.contains("sharing toolbar") || t.contains("presenter toolbar");
    }
    if o.contains("webex") {
        return t.contains("sharing") && (t.contains("toolbar") || t.contains("you're sharing") || t.contains("you are sharing"));
    }
    if o.contains("slack") {
        return t.contains("screen share") && t.contains("huddle");
    }
    if o == "firefox" {
        // Firefox's indicator also shows for mic/camera only; require the screen wording.
        return t.contains("sharing indicator") && t.contains("screen");
    }
    false
}

/// macOS Screen Sharing server: `screensharingd` runs while someone views this Mac.
pub fn remote_screen_session() -> bool {
    process_running(&["screensharingd"])
}

fn process_running(names: &[&str]) -> bool {
    let n = unsafe { proc_listallpids(std::ptr::null_mut(), 0) };
    if n <= 0 {
        return false;
    }
    let mut pids = vec![0i32; n as usize + 64];
    let bytes = (pids.len() * std::mem::size_of::<i32>()) as i32;
    let got = unsafe { proc_listallpids(pids.as_mut_ptr() as *mut c_void, bytes) };
    if got <= 0 {
        return false;
    }
    pids.truncate((got as usize).min(pids.len()));
    let size = std::mem::size_of::<ProcBsdShortInfo>() as i32;
    for pid in pids {
        if pid <= 0 {
            continue;
        }
        let mut info = ProcBsdShortInfo::default();
        let got = unsafe { proc_pidinfo(pid, PROC_PIDT_SHORTBSDINFO, 0, &mut info as *mut _ as *mut c_void, size) };
        if got == size {
            let end = info.comm.iter().position(|&b| b == 0).unwrap_or(info.comm.len());
            let name = &info.comm[..end];
            if names.iter().any(|n| n.as_bytes() == name) {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn call_apps() {
        assert!(is_call_app("us.zoom.xos", &[]));
        assert!(is_call_app("com.apple.FaceTime", &[]));
        assert!(is_call_app("com.microsoft.teams2", &[]));
        assert!(!is_call_app("com.apple.TextEdit", &["Meet - abc-defg-hij"]));
        assert!(is_call_app("com.google.Chrome", &["Inbox", "Meet – abc-defg-hij"]));
        assert!(is_call_app("company.thebrowser.Browser", &["Zoom Meeting"]));
        assert!(!is_call_app("com.google.Chrome", &["Meeting notes - Google Docs"]));
        assert!(!is_call_app("com.google.Chrome", &[]));
        assert!(!is_call_app("com.tinyspeck.slackmacgap", &["Slack | general"]));
        assert!(is_call_app("com.tinyspeck.slackmacgap", &["Huddle: #design"]));
    }

    #[test]
    fn mic_user_filter() {
        let me = 100;
        let u = |pid, b: Option<&str>| MicUser { pid, bundle_id: b.map(str::to_string) };
        assert!(!is_call_mic_user(&u(100, Some("us.zoom.xos")), me), "own pid");
        assert!(is_call_mic_user(&u(200, Some("us.zoom.xos")), me));
        assert!(is_call_mic_user(&u(200, None), me));
        assert!(!is_call_mic_user(&u(200, Some("com.apple.corespeechd")), me));
        assert!(!is_call_mic_user(&u(200, Some("com.apple.logic10")), me));
    }

    #[test]
    fn share_indicators() {
        assert!(is_share_indicator("Google Chrome", "meet.google.com is sharing your screen."));
        assert!(is_share_indicator("Microsoft Edge", "teams.microsoft.com is sharing a window."));
        assert!(is_share_indicator("zoom.us", "zoom share toolbar window"));
        assert!(is_share_indicator("zoom.us", "zoom share statusbar window"));
        assert!(!is_share_indicator("zoom.us", "Zoom Meeting"));
        assert!(is_share_indicator("Microsoft Teams", "Sharing control bar | Microsoft Teams"));
        assert!(!is_share_indicator("Microsoft Teams", "Chat | Microsoft Teams"));
        assert!(!is_share_indicator("Slack", "Slack | #screen-sharing-tips"));
        assert!(!is_share_indicator("Google Chrome", ""));
        assert!(!is_share_indicator("Firefox", "Firefox — Sharing Indicator"));
    }

    #[test]
    fn meeting_titles() {
        assert!(is_meeting_title("Meet - xyz-abcd-efg"));
        assert!(is_meeting_title("Meeting with Ana | Microsoft Teams"));
        assert!(!is_meeting_title("Meeting agenda.docx"));
    }

    #[test]
    fn finds_launchd() {
        // launchd is pid 1 on every Mac; proves the libproc walk works.
        assert!(process_running(&["launchd"]));
        assert!(!process_running(&["definitely-not-a-process-kite"]));
    }
}

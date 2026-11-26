//! Key-combo parsing and the US ANSI virtual keycode table.
//!
//! Accepts forgiving spellings: `cmd+shift+4`, `Command+S`, `⌘S`, `⌘⇧4`, `ctrl-a`, `Return`,
//! `esc`, `Page Down`, `arrow_up`, `F5`, `cmd++` (the plus key), `shift+tab`, `fn`, ...
//!
//! Keycodes are physical positions on a US ANSI keyboard. Text is never typed through this
//! table: `Action::Type` uses unicode events, so typing works on any layout. Only shortcuts use
//! keycodes, so on a non-QWERTY layout a letter shortcut presses the key at the US position.

use anyhow::{Result, bail};

pub(crate) const FLAG_NON_COALESCED: u64 = 0x0000_0100;
pub(crate) const FLAG_SHIFT: u64 = 0x0002_0000 | 0x0000_0002; // + left-shift device bit
pub(crate) const FLAG_CONTROL: u64 = 0x0004_0000 | 0x0000_0001; // + left-control device bit
pub(crate) const FLAG_OPTION: u64 = 0x0008_0000 | 0x0000_0020; // + left-option device bit
pub(crate) const FLAG_COMMAND: u64 = 0x0010_0000 | 0x0000_0008; // + left-command device bit
pub(crate) const FLAG_NUMPAD: u64 = 0x0020_0000;
pub(crate) const FLAG_FN: u64 = 0x0080_0000;

pub(crate) const KC_RETURN: u16 = 36;
pub(crate) const KC_TAB: u16 = 48;
pub(crate) const KC_ESCAPE: u16 = 53;
pub(crate) const KC_DELETE: u16 = 51;
pub(crate) const KC_FORWARD_DELETE: u16 = 117;
pub(crate) const KC_KEYPAD_ENTER: u16 = 76;

/// Modifier keys, in the order they are pressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Modifier {
    Command,
    Control,
    Option,
    Shift,
    Fn,
}

impl Modifier {
    pub const ALL: [Modifier; 5] = [Modifier::Command, Modifier::Control, Modifier::Option, Modifier::Shift, Modifier::Fn];

    pub fn keycode(self) -> u16 {
        match self {
            Modifier::Command => 55,
            Modifier::Shift => 56,
            Modifier::Option => 58,
            Modifier::Control => 59,
            Modifier::Fn => 63,
        }
    }

    pub fn flag(self) -> u64 {
        match self {
            Modifier::Command => FLAG_COMMAND,
            Modifier::Shift => FLAG_SHIFT,
            Modifier::Option => FLAG_OPTION,
            Modifier::Control => FLAG_CONTROL,
            Modifier::Fn => FLAG_FN,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Modifier::Command => "cmd",
            Modifier::Shift => "shift",
            Modifier::Option => "opt",
            Modifier::Control => "ctrl",
            Modifier::Fn => "fn",
        }
    }
}

/// A non-modifier key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    pub code: u16,
    /// Flags a real keyboard adds for this key (fn for F-keys/navigation, numpad for arrows).
    pub extra_flags: u64,
    pub name: &'static str,
}

/// A parsed shortcut: modifiers plus at most one main key (a modifier-only combo is allowed,
/// e.g. holding `shift`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Combo {
    pub mods: Vec<Modifier>,
    pub key: Option<Key>,
}

impl Combo {
    pub fn has(&self, m: Modifier) -> bool {
        self.mods.contains(&m)
    }

    /// Modifier flags for the whole combo.
    pub fn mod_flags(&self) -> u64 {
        self.mods.iter().fold(0, |acc, m| acc | m.flag())
    }

    /// Canonical text, e.g. `cmd+shift+4`.
    pub fn describe(&self) -> String {
        let mut parts: Vec<&str> = Modifier::ALL.iter().filter(|m| self.has(**m)).map(|m| m.name()).collect();
        if let Some(k) = &self.key {
            parts.push(k.name);
        }
        parts.join("+")
    }

    fn add_mod(&mut self, m: Modifier) {
        if !self.has(m) {
            self.mods.push(m);
        }
    }

    /// What this combo does, from its parsed key code and modifier set (never from the raw
    /// string), so every spelling `parse_combo` accepts classifies the same way: `command+q`,
    /// `⌘Q`, `cmd-q`, `q+cmd`, `meta+q` and `shift+cmd+q` all quit.
    pub fn class(&self) -> KeyClass {
        let cmd = self.has(Modifier::Command);
        let ctrl = self.has(Modifier::Control);
        let opt = self.has(Modifier::Option);
        let shift = self.has(Modifier::Shift);
        let Some(k) = self.key else { return KeyClass::default() };
        let name = k.name;
        let is_return = k.code == KC_RETURN || k.code == KC_KEYPAD_ENTER;
        // Delete / Forward Delete with any modifiers (⌥⌫ deletes a word, ⌘⌫ a line or moves a
        // Finder item to the Trash, ⇧⌘⌫ / ⌥⇧⌘⌫ empty the Trash), plus the Emacs-style text
        // deletes ⌃H, ⌃D and ⌃K that every Cocoa text field honours.
        let deletes = k.code == KC_DELETE || k.code == KC_FORWARD_DELETE || (ctrl && !cmd && matches!(name, "h" | "d" | "k"));
        // ⌘Q (any extra modifiers: ⇧⌘Q logs out, ⌥⇧⌘Q without asking) and ⌥⌘Esc (Force Quit).
        let quits = cmd && (name == "q" || (opt && k.code == KC_ESCAPE));
        let empties_trash = cmd && shift && k.code == KC_DELETE;
        let pastes = cmd && name == "v";
        // A character a field would receive as text (no ⌘ / ⌃ shortcut around it).
        let printable = !cmd && !ctrl && (name == "space" || name.chars().count() == 1);
        KeyClass {
            deletes,
            quits,
            returns: is_return,
            mod_return: is_return && (cmd || ctrl),
            pastes,
            printable,
            empties_trash,
        }
    }
}

/// What a key combo does, for risk checks (see [`Combo::class`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct KeyClass {
    /// Deletes text or items (Delete, Forward Delete, ⌥⌫, ⌘⌫, ⌃H/⌃D/⌃K …).
    pub deletes: bool,
    /// Quits an app, logs out or force-quits (⌘Q, ⇧⌘Q, ⌥⌘Esc).
    pub quits: bool,
    /// Return or keypad Enter, with any modifiers.
    pub returns: bool,
    /// ⌘Return / ⌃Return (sends in most mail and chat apps).
    pub mod_return: bool,
    /// ⌘V and its variants (pastes whatever is on the clipboard).
    pub pastes: bool,
    /// Types a printable character into the focused field.
    pub printable: bool,
    /// ⇧⌘⌫ (and with ⌥: no confirmation) empties the Trash in Finder.
    pub empties_trash: bool,
}

impl KeyClass {
    /// Would this key put text into the focused field (or submit it)? Used for the password
    /// field check before `key` actions.
    pub fn enters_text(&self) -> bool {
        self.printable || self.pastes || self.returns
    }
}

const fn k(code: u16, name: &'static str) -> Key {
    Key { code, extra_flags: 0, name }
}
const fn fk(code: u16, name: &'static str) -> Key {
    Key { code, extra_flags: FLAG_FN, name }
}
const fn ak(code: u16, name: &'static str) -> Key {
    Key { code, extra_flags: FLAG_FN | FLAG_NUMPAD, name }
}

/// US ANSI keycode of an unshifted character.
fn char_key(c: char) -> Option<Key> {
    let key = match c {
        'a' => k(0, "a"),
        's' => k(1, "s"),
        'd' => k(2, "d"),
        'f' => k(3, "f"),
        'h' => k(4, "h"),
        'g' => k(5, "g"),
        'z' => k(6, "z"),
        'x' => k(7, "x"),
        'c' => k(8, "c"),
        'v' => k(9, "v"),
        'b' => k(11, "b"),
        'q' => k(12, "q"),
        'w' => k(13, "w"),
        'e' => k(14, "e"),
        'r' => k(15, "r"),
        'y' => k(16, "y"),
        't' => k(17, "t"),
        '1' => k(18, "1"),
        '2' => k(19, "2"),
        '3' => k(20, "3"),
        '4' => k(21, "4"),
        '6' => k(22, "6"),
        '5' => k(23, "5"),
        '=' => k(24, "="),
        '9' => k(25, "9"),
        '7' => k(26, "7"),
        '-' => k(27, "-"),
        '8' => k(28, "8"),
        '0' => k(29, "0"),
        ']' => k(30, "]"),
        'o' => k(31, "o"),
        'u' => k(32, "u"),
        '[' => k(33, "["),
        'i' => k(34, "i"),
        'p' => k(35, "p"),
        'l' => k(37, "l"),
        'j' => k(38, "j"),
        '\'' => k(39, "'"),
        'k' => k(40, "k"),
        ';' => k(41, ";"),
        '\\' => k(42, "\\"),
        ',' => k(43, ","),
        '/' => k(44, "/"),
        'n' => k(45, "n"),
        'm' => k(46, "m"),
        '.' => k(47, "."),
        '`' => k(50, "`"),
        ' ' => k(49, "space"),
        _ => return None,
    };
    Some(key)
}

/// Shifted US symbols → their base character.
fn unshift(c: char) -> Option<char> {
    Some(match c {
        '!' => '1',
        '@' => '2',
        '#' => '3',
        '$' => '4',
        '%' => '5',
        '^' => '6',
        '&' => '7',
        '*' => '8',
        '(' => '9',
        ')' => '0',
        '_' => '-',
        '+' => '=',
        '{' => '[',
        '}' => ']',
        '|' => '\\',
        ':' => ';',
        '"' => '\'',
        '<' => ',',
        '>' => '.',
        '?' => '/',
        '~' => '`',
        _ => return None,
    })
}

fn modifier_named(n: &str) -> Option<Modifier> {
    Some(match n {
        "cmd" | "command" | "meta" | "super" | "win" | "windows" | "⌘" | "lcmd" | "leftcmd" | "cmdorctrl" => {
            Modifier::Command
        }
        "shift" | "⇧" | "lshift" | "leftshift" => Modifier::Shift,
        "ctrl" | "control" | "ctl" | "⌃" | "lctrl" | "leftctrl" => Modifier::Control,
        "alt" | "opt" | "option" | "⌥" | "lalt" | "leftalt" | "loption" => Modifier::Option,
        "fn" | "function" | "globe" | "🌐" => Modifier::Fn,
        _ => return None,
    })
}

/// A named key (normalized: lowercase, no spaces/underscores/hyphens). Returns the key and
/// whether shift is implied.
fn key_named(n: &str) -> Option<(Key, bool)> {
    let key = match n {
        "return" | "enter" | "ret" | "newline" | "cr" | "↩" | "⏎" | "↵" => k(KC_RETURN, "return"),
        "kpenter" | "numpadenter" | "keypadenter" | "kpreturn" => k(76, "kpenter"),
        "tab" | "⇥" => k(KC_TAB, "tab"),
        "space" | "spacebar" | "spc" | "␣" => k(49, "space"),
        "delete" | "backspace" | "bksp" | "back" | "bs" | "del" | "⌫" => k(51, "delete"),
        "forwarddelete" | "fwddelete" | "deleteforward" | "fdel" | "fwddel" | "forwarddel" | "⌦" => {
            fk(117, "forwarddelete")
        }
        "escape" | "esc" | "⎋" => k(KC_ESCAPE, "esc"),
        "left" | "leftarrow" | "arrowleft" | "←" => ak(123, "left"),
        "right" | "rightarrow" | "arrowright" | "→" => ak(124, "right"),
        "down" | "downarrow" | "arrowdown" | "↓" => ak(125, "down"),
        "up" | "uparrow" | "arrowup" | "↑" => ak(126, "up"),
        "home" | "↖" => fk(115, "home"),
        "end" | "↘" => fk(119, "end"),
        "pageup" | "pgup" | "⇞" => fk(116, "pageup"),
        "pagedown" | "pgdn" | "pgdown" | "⇟" => fk(121, "pagedown"),
        "help" | "insert" | "ins" => fk(114, "help"),
        "capslock" | "caps" | "⇪" => k(57, "capslock"),
        "f1" => fk(122, "f1"),
        "f2" => fk(120, "f2"),
        "f3" => fk(99, "f3"),
        "f4" => fk(118, "f4"),
        "f5" => fk(96, "f5"),
        "f6" => fk(97, "f6"),
        "f7" => fk(98, "f7"),
        "f8" => fk(100, "f8"),
        "f9" => fk(101, "f9"),
        "f10" => fk(109, "f10"),
        "f11" => fk(103, "f11"),
        "f12" => fk(111, "f12"),
        "f13" => fk(105, "f13"),
        "f14" => fk(107, "f14"),
        "f15" => fk(113, "f15"),
        "f16" => fk(106, "f16"),
        "f17" => fk(64, "f17"),
        "f18" => fk(79, "f18"),
        "f19" => fk(80, "f19"),
        "f20" => fk(90, "f20"),
        "minus" | "dash" | "hyphen" => k(27, "-"),
        "equal" | "equals" => k(24, "="),
        "plus" => return Some((k(24, "="), true)),
        "comma" => k(43, ","),
        "period" | "dot" | "fullstop" => k(47, "."),
        "slash" | "forwardslash" => k(44, "/"),
        "backslash" => k(42, "\\"),
        "semicolon" => k(41, ";"),
        "quote" | "apostrophe" | "singlequote" => k(39, "'"),
        "backtick" | "backquote" | "grave" => k(50, "`"),
        "tilde" => return Some((k(50, "`"), true)),
        "leftbracket" | "bracketleft" | "openbracket" => k(33, "["),
        "rightbracket" | "bracketright" | "closebracket" => k(30, "]"),
        _ => {
            let mut it = n.chars();
            let c = it.next()?;
            if it.next().is_some() {
                return None;
            }
            if let Some(key) = char_key(c) {
                return Some((key, false));
            }
            let base = unshift(c)?;
            return Some((char_key(base)?, true));
        }
    };
    Some((key, false))
}

/// Lowercase and drop separators, keeping a lone separator character as itself.
fn normalize(token: &str) -> String {
    let t = token.trim();
    if t.chars().count() == 1 {
        return t.to_lowercase();
    }
    t.chars().filter(|c| !matches!(c, ' ' | '_' | '-')).flat_map(char::to_lowercase).collect()
}

/// Error text shared with the drive loop (the model reads it).
fn unknown(tok: &str) -> anyhow::Error {
    anyhow::anyhow!("Unknown key: {tok:?}. Nothing was pressed.")
}

fn add_token(c: &mut Combo, raw: &str) -> Result<()> {
    // "ctrl--" / "cmd shift --": everything before, then the minus key.
    if let Some(body) = raw.trim().strip_suffix("--") {
        let body = body.trim();
        if !body.is_empty() {
            add_token(c, body)?;
        }
        return add_token(c, "-");
    }
    let n = normalize(raw);
    if n.is_empty() {
        return Ok(());
    }
    if let Some(m) = modifier_named(&n) {
        c.add_mod(m);
        return Ok(());
    }
    if let Some((key, shift)) = key_named(&n) {
        if c.key.is_some() {
            bail!("A key combo can have only one main key (got {raw:?} as a second one). Nothing was pressed.");
        }
        if shift {
            c.add_mod(Modifier::Shift);
        }
        c.key = Some(key);
        return Ok(());
    }
    // Maybe several tokens joined by spaces or hyphens: "cmd shift s", "ctrl-a", "ctrl--".
    let raw = raw.trim();
    if raw.contains([' ', '-']) && raw.chars().count() > 1 {
        let parts: Vec<&str> = raw.split([' ', '-']).filter(|p| !p.trim().is_empty()).collect();
        if parts.len() > 1 {
            for p in &parts {
                let pn = normalize(p);
                if modifier_named(&pn).is_none() && key_named(&pn).is_none() {
                    return Err(unknown(raw));
                }
            }
            for p in parts {
                add_token(c, p)?;
            }
            return Ok(());
        }
    }
    Err(unknown(raw))
}

/// Parse a key combo such as `cmd+shift+s`, `⌘S`, `Return`, `esc`, `f5`, `cmd+space`.
pub fn parse_combo(s: &str) -> Result<Combo> {
    let s = s.trim();
    if s.is_empty() {
        bail!("Empty key combo. Nothing was pressed.");
    }
    if s.chars().count() > 64 {
        bail!("Key combo is too long. Nothing was pressed.");
    }
    let mut c = Combo::default();
    // Modifier symbols can appear anywhere ("⌘⇧S", "⌘+S").
    let mut rest = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '⌘' => c.add_mod(Modifier::Command),
            '⇧' => c.add_mod(Modifier::Shift),
            '⌥' => c.add_mod(Modifier::Option),
            '⌃' => c.add_mod(Modifier::Control),
            _ => rest.push(ch),
        }
    }
    let mut rest = rest.trim().to_string();
    // A trailing '+' is the plus key itself: "+", "cmd++", "cmd + +".
    let mut plus_key = false;
    if rest.ends_with('+') {
        rest.pop();
        let trimmed = rest.trim_end();
        rest = trimmed.strip_suffix('+').unwrap_or(trimmed).to_string();
        plus_key = true;
    }
    for part in rest.split('+') {
        add_token(&mut c, part)?;
    }
    if plus_key {
        add_token(&mut c, "+")?;
    }
    if c.mods.is_empty() && c.key.is_none() {
        return Err(unknown(s));
    }
    Ok(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> String {
        parse_combo(s).unwrap().describe()
    }

    #[test]
    fn basic_combos() {
        assert_eq!(d("cmd+shift+4"), "cmd+shift+4");
        assert_eq!(d("Command+S"), "cmd+s");
        assert_eq!(d("command+s"), "cmd+s");
        assert_eq!(d("⌘S"), "cmd+s");
        assert_eq!(d("⌘⇧4"), "cmd+shift+4");
        assert_eq!(d("⌘ + S"), "cmd+s");
        assert_eq!(d("ctrl-a"), "ctrl+a");
        assert_eq!(d("ctrl alt delete"), "ctrl+opt+delete");
        assert_eq!(d("cmd+space"), "cmd+space");
        assert_eq!(d("shift+tab"), "shift+tab");
        assert_eq!(d("CTRL+C"), "ctrl+c");
        assert_eq!(d("option+left"), "opt+left");
        assert_eq!(d("fn+f"), "fn+f");
    }

    #[test]
    fn named_keys() {
        assert_eq!(parse_combo("Return").unwrap().key.unwrap().code, 36);
        assert_eq!(parse_combo("enter").unwrap().key.unwrap().code, 36);
        assert_eq!(parse_combo("esc").unwrap().key.unwrap().code, 53);
        assert_eq!(parse_combo("Escape").unwrap().key.unwrap().code, 53);
        assert_eq!(parse_combo("tab").unwrap().key.unwrap().code, 48);
        assert_eq!(parse_combo("space").unwrap().key.unwrap().code, 49);
        assert_eq!(parse_combo("backspace").unwrap().key.unwrap().code, 51);
        assert_eq!(parse_combo("delete").unwrap().key.unwrap().code, 51);
        assert_eq!(parse_combo("forward delete").unwrap().key.unwrap().code, 117);
        assert_eq!(parse_combo("forward_delete").unwrap().key.unwrap().code, 117);
        assert_eq!(parse_combo("Home").unwrap().key.unwrap().code, 115);
        assert_eq!(parse_combo("end").unwrap().key.unwrap().code, 119);
        assert_eq!(parse_combo("PageUp").unwrap().key.unwrap().code, 116);
        assert_eq!(parse_combo("Page Down").unwrap().key.unwrap().code, 121);
        assert_eq!(parse_combo("page_down").unwrap().key.unwrap().code, 121);
        assert_eq!(parse_combo("arrow_up").unwrap().key.unwrap().code, 126);
        assert_eq!(parse_combo("ArrowLeft").unwrap().key.unwrap().code, 123);
        assert_eq!(parse_combo("right").unwrap().key.unwrap().code, 124);
        assert_eq!(parse_combo("down").unwrap().key.unwrap().code, 125);
    }

    #[test]
    fn function_keys() {
        let codes = [122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111];
        for (i, code) in codes.iter().enumerate() {
            let c = parse_combo(&format!("F{}", i + 1)).unwrap();
            assert_eq!(c.key.unwrap().code, *code, "F{}", i + 1);
            assert_eq!(c.key.unwrap().extra_flags & FLAG_FN, FLAG_FN);
        }
    }

    #[test]
    fn letters_and_digits() {
        let letters = "asdfhgzxcvbqweryt";
        let codes = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 11, 12, 13, 14, 15, 16, 17];
        for (ch, code) in letters.chars().zip(codes) {
            assert_eq!(parse_combo(&ch.to_string()).unwrap().key.unwrap().code, code, "{ch}");
        }
        let digits = [('1', 18), ('2', 19), ('3', 20), ('4', 21), ('5', 23), ('6', 22), ('7', 26), ('8', 28), ('9', 25), ('0', 29)];
        for (ch, code) in digits {
            assert_eq!(parse_combo(&format!("cmd+{ch}")).unwrap().key.unwrap().code, code);
        }
        assert_eq!(parse_combo("o").unwrap().key.unwrap().code, 31);
        assert_eq!(parse_combo("m").unwrap().key.unwrap().code, 46);
        // Uppercase letters do not imply shift.
        assert!(!parse_combo("S").unwrap().has(Modifier::Shift));
    }

    #[test]
    fn plus_and_shifted_symbols() {
        let c = parse_combo("cmd++").unwrap();
        assert_eq!(c.key.unwrap().code, 24);
        assert!(c.has(Modifier::Shift) && c.has(Modifier::Command));
        let c = parse_combo("+").unwrap();
        assert_eq!(c.key.unwrap().code, 24);
        assert!(c.has(Modifier::Shift));
        let c = parse_combo("cmd+?").unwrap();
        assert_eq!(c.key.unwrap().code, 44);
        assert!(c.has(Modifier::Shift));
        assert_eq!(d("cmd+-"), "cmd+-");
        assert_eq!(d("cmd+="), "cmd+=");
        assert_eq!(d("ctrl--"), "ctrl+-");
    }

    #[test]
    fn modifier_only() {
        let c = parse_combo("shift").unwrap();
        assert!(c.key.is_none());
        assert_eq!(c.mods, vec![Modifier::Shift]);
        assert_eq!(c.mod_flags(), FLAG_SHIFT);
    }

    #[test]
    fn rejects_bad() {
        assert!(parse_combo("").is_err());
        assert!(parse_combo("   ").is_err());
        assert!(parse_combo("cmd+banana").is_err());
        assert!(parse_combo("é").is_err());
        assert!(parse_combo("a+b").is_err());
        assert!(parse_combo(&"x".repeat(100)).is_err());
        let e = parse_combo("cmd+zzz").unwrap_err().to_string();
        assert!(e.contains("Nothing was pressed"), "{e}");
    }

    fn class(s: &str) -> KeyClass {
        parse_combo(s).unwrap_or_else(|e| panic!("{s}: {e}")).class()
    }

    #[test]
    fn risky_spellings_classify_the_same() {
        for q in ["cmd+q", "command+q", "⌘q", "⌘Q", "cmd-q", "q+cmd", "meta+q", "shift+cmd+q", "cmd+alt+shift+q", "Command Q"] {
            assert!(class(q).quits, "{q}");
        }
        assert!(class("cmd+option+esc").quits && class("⌥⌘⎋").quits);
        assert!(!class("cmd+w").quits && !class("q").quits && !class("ctrl+q").quits);
        for d in ["delete", "backspace", "⌫", "bksp", "bs", "del", "alt+backspace", "opt+delete", "option+⌫", "cmd+backspace", "cmd+shift+backspace",
                  "cmd+alt+shift+delete", "forward delete", "⌦", "fn+delete", "ctrl+h", "ctrl+d", "ctrl+k"] {
            assert!(class(d).deletes, "{d}");
        }
        assert!(class("cmd+shift+delete").empties_trash && class("cmd+alt+shift+backspace").empties_trash);
        assert!(!class("cmd+delete").empties_trash);
        assert!(!class("cmd+d").deletes && !class("cmd+k").deletes && !class("d").deletes);
        for r in ["return", "enter", "↩", "⏎", "↵", "kpenter", "numpadenter", "keypad enter", "shift+return", "ctrl+return", "cmd+enter"] {
            assert!(class(r).returns, "{r}");
        }
        assert!(class("ctrl+return").mod_return && class("⌘↩").mod_return && class("cmd+kpenter").mod_return);
        assert!(!class("return").mod_return && !class("shift+return").mod_return);
        assert!(class("cmd+v").pastes && class("cmd+shift+v").pastes && class("⌘⌥⇧V").pastes && !class("v").pastes && !class("ctrl+v").pastes);
        assert!(class("a").printable && class("shift+a").printable && class("space").printable && class("opt+e").printable && class("@").printable);
        assert!(!class("cmd+a").printable && !class("ctrl+a").printable && !class("tab").printable && !class("left").printable && !class("f5").printable);
        assert!(class("x").enters_text() && class("cmd+v").enters_text() && class("return").enters_text());
        assert!(!class("cmd+b").enters_text() && !class("tab").enters_text() && !class("esc").enters_text());
        assert_eq!(parse_combo("shift").unwrap().class(), KeyClass::default());
        assert_eq!(class("cmd+b"), KeyClass::default());
    }

    #[test]
    fn flags() {
        let c = parse_combo("cmd+shift+s").unwrap();
        assert_eq!(c.mod_flags(), FLAG_COMMAND | FLAG_SHIFT);
        assert_eq!(parse_combo("up").unwrap().key.unwrap().extra_flags, FLAG_FN | FLAG_NUMPAD);
        assert_eq!(parse_combo("a").unwrap().key.unwrap().extra_flags, 0);
    }
}

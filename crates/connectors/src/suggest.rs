//! Suggest-connect: map the front app (bundle id) or the browser's site to something Kite can
//! connect: a Codex app (ChatGPT connector, matched by name in `app/list`) and/or a Kite skill.
//! Rate limits and snoozes live in [`crate::Store`].

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Suggest {
    /// Stable key for snoozes ("google-drive" covers Docs, Sheets and Slides too).
    pub key: String,
    /// What the user is looking at, for the card ("Google Sheets").
    pub title: String,
    /// Display name of the Codex app (in `app/list`) or plugin (in `plugin/list`, often listed
    /// only under an opaque `app-…` id) to look for; see [`Suggest::matches_app_name`].
    pub app_hint: Option<String>,
    /// Plugin `name` in the remote Codex catalog (`<name>@openai-curated-remote`), when known.
    pub plugin_hint: Option<String>,
    /// Kite skill (folder under `app/skills`) that knows how to work with it.
    pub skill: Option<String>,
}

impl Suggest {
    /// Does a Codex app's or plugin's display name mean this connector? Exact after
    /// normalising: case, spaces and punctuation ignored, a leading "Microsoft" and a trailing
    /// "(Beta)"-style note dropped. So "Microsoft Outlook Email" and "Outlook Email" match the
    /// hint "Outlook Email", "GitLab (Beta)" matches "GitLab", but "ZoomInfo" doesn't match
    /// "Zoom". Use it on `AppInfo::name` and on `PluginSummary::display_name()`.
    pub fn matches_app_name(&self, app_name: &str) -> bool {
        let Some(hint) = &self.app_hint else { return false };
        let h = normalize_app_name(hint);
        !h.is_empty() && normalize_app_name(app_name) == h
    }
}

fn normalize_app_name(s: &str) -> String {
    let base = match s.find('(') {
        Some(i) if i > 0 => &s[..i],
        _ => s,
    };
    let squashed: String = base.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect();
    match squashed.strip_prefix("microsoft") {
        Some(rest) if !rest.is_empty() => rest.to_owned(),
        _ => squashed,
    }
}

struct Rule {
    key: &'static str,
    title: &'static str,
    app: Option<&'static str>,
    plugin: Option<&'static str>,
    skill: Option<&'static str>,
    bundles: &'static [&'static str],
    /// Host or parent domain ("slack.com" also matches "acme.slack.com").
    hosts: &'static [&'static str],
    /// Only when the URL path starts with this (checked when a path is known).
    path: Option<&'static str>,
}

const fn r(key: &'static str, title: &'static str) -> Rule {
    Rule { key, title, app: None, plugin: None, skill: None, bundles: &[], hosts: &[], path: None }
}

impl Rule {
    const fn app(mut self, a: &'static str) -> Self {
        self.app = Some(a);
        self
    }
    const fn plugin(mut self, p: &'static str) -> Self {
        self.plugin = Some(p);
        self
    }
    const fn skill(mut self, s: &'static str) -> Self {
        self.skill = Some(s);
        self
    }
    const fn bundles(mut self, b: &'static [&'static str]) -> Self {
        self.bundles = b;
        self
    }
    const fn hosts(mut self, h: &'static [&'static str]) -> Self {
        self.hosts = h;
        self
    }
    const fn path(mut self, p: &'static str) -> Self {
        self.path = Some(p);
        self
    }
}

/// Order matters: path-specific rules come before the host-wide one for the same host.
const RULES: &[Rule] = &[
    r("gmail", "Gmail").app("Gmail").plugin("gmail").skill("gmail").hosts(&["mail.google.com", "gmail.com"]),
    r("google-calendar", "Google Calendar").app("Google Calendar").plugin("google-calendar").skill("google-calendar").hosts(&["calendar.google.com"]),
    r("google-drive", "Google Docs").app("Google Drive").plugin("google-drive").skill("google-drive-docs").hosts(&["docs.google.com"]).path("/document"),
    r("google-drive", "Google Sheets").app("Google Drive").plugin("google-drive").skill("google-drive-docs").hosts(&["docs.google.com"]).path("/spreadsheets"),
    r("google-drive", "Google Slides").app("Google Drive").plugin("google-drive").skill("google-drive-docs").hosts(&["docs.google.com"]).path("/presentation"),
    r("google-drive", "Google Drive").app("Google Drive").plugin("google-drive").skill("google-drive-docs").hosts(&["drive.google.com", "docs.google.com", "sheets.google.com", "slides.google.com"]),
    r("slack", "Slack").app("Slack").plugin("slack").skill("slack").bundles(&["com.tinyspeck.slackmacgap"]).hosts(&["slack.com"]),
    r("notion", "Notion").app("Notion").plugin("notion").skill("notion").bundles(&["notion.id"]).hosts(&["notion.so", "notion.site", "notion.com"]),
    r("linear", "Linear").app("Linear").plugin("linear").skill("linear").bundles(&["com.linear"]).hosts(&["linear.app"]),
    r("github", "GitHub").app("GitHub").plugin("github").skill("github").bundles(&["com.github.GitHubClient"]).hosts(&["github.com"]),
    r("gitlab", "GitLab").app("GitLab").plugin("gitlab").hosts(&["gitlab.com"]),
    r("atlassian", "Confluence").app("Atlassian").skill("jira").hosts(&["atlassian.net"]).path("/wiki"),
    r("atlassian", "Jira").app("Atlassian").skill("jira").hosts(&["atlassian.net"]),
    r("figma", "Figma").app("Figma").plugin("figma").bundles(&["com.figma.Desktop"]).hosts(&["figma.com"]),
    r("asana", "Asana").app("Asana").plugin("asana").hosts(&["asana.com"]),
    r("trello", "Trello").app("Trello").bundles(&["com.atlassian.trello"]).hosts(&["trello.com"]),
    r("hubspot", "HubSpot").app("HubSpot").plugin("hubspot").hosts(&["hubspot.com"]),
    r("salesforce", "Salesforce").app("Salesforce").plugin("salesforce").hosts(&["salesforce.com", "force.com"]),
    r("dropbox", "Dropbox").app("Dropbox").bundles(&["com.getdropbox.dropbox"]).hosts(&["dropbox.com"]),
    r("box", "Box").app("Box").plugin("box").bundles(&["com.box.desktop"]).hosts(&["box.com"]),
    r("outlook", "Outlook").app("Outlook Email").plugin("outlook-email").bundles(&["com.microsoft.Outlook"]).hosts(&["outlook.office.com", "outlook.live.com", "outlook.office365.com", "outlook.cloud.microsoft"]),
    r("teams", "Microsoft Teams").app("Teams").plugin("teams").bundles(&["com.microsoft.teams2", "com.microsoft.teams"]).hosts(&["teams.microsoft.com", "teams.live.com", "teams.cloud.microsoft"]),
    r("sharepoint", "SharePoint").app("SharePoint").plugin("sharepoint").hosts(&["sharepoint.com"]),
    r("zoom", "Zoom").app("Zoom").plugin("zoom").bundles(&["us.zoom.xos"]).hosts(&["zoom.us"]),
    r("airtable", "Airtable").app("Airtable").plugin("airtable").hosts(&["airtable.com"]),
    r("clickup", "ClickUp").app("ClickUp").plugin("clickup").hosts(&["clickup.com"]),
    r("monday", "monday.com").app("monday.com").plugin("monday-com").hosts(&["monday.com"]),
    r("calendly", "Calendly").app("Calendly").plugin("calendly").hosts(&["calendly.com"]),
    r("vercel", "Vercel").app("Vercel").plugin("vercel").skill("vercel-deploy").hosts(&["vercel.com"]),
    r("spotify", "Spotify").app("Spotify").skill("spotify-music").bundles(&["com.spotify.client"]).hosts(&["open.spotify.com"]),
    r("todoist", "Todoist").app("Todoist").bundles(&["com.todoist.mac.Todoist"]).hosts(&["todoist.com"]),
    // Local-only: nothing to link; the card points at the skill (Obsidian also needs its vault folder).
    r("obsidian", "Obsidian").skill("obsidian").bundles(&["md.obsidian"]),
    r("things", "Things").skill("mac-apps").bundles(&["com.culturedcode.ThingsMac"]),
];

/// The connector for the front app's bundle id or the browser's site. `url_host` may be a bare
/// host (`docs.google.com`) or a whole URL (then the path picks Docs vs Sheets vs Slides).
/// A matching bundle wins over the site.
pub fn suggestion_for(bundle: Option<&str>, url_host: Option<&str>) -> Option<Suggest> {
    if let Some(b) = bundle.map(str::trim).filter(|b| !b.is_empty())
        && let Some(rule) = RULES.iter().find(|r| r.bundles.iter().any(|x| x.eq_ignore_ascii_case(b)))
    {
        return Some(to_suggest(rule));
    }
    let (host, path) = split_host_path(url_host?)?;
    RULES
        .iter()
        .find(|r| {
            r.hosts.iter().any(|h| host == *h || host.ends_with(&format!(".{h}")))
                && r.path.is_none_or(|p| path.as_deref().is_some_and(|x| x.starts_with(p)))
        })
        .map(to_suggest)
}

/// Every key the map can produce (for settings / tests).
pub fn known_keys() -> Vec<&'static str> {
    let mut v: Vec<&str> = RULES.iter().map(|r| r.key).collect();
    v.dedup();
    v
}

/// Every Codex app display name and plugin name the map can suggest (to keep a small,
/// relevant slice of the 5000-app `app/list` and 15000-plugin `plugin/list` catalogs).
pub fn catalog_hints() -> (Vec<&'static str>, Vec<&'static str>) {
    let mut apps: Vec<&str> = RULES.iter().filter_map(|r| r.app).collect();
    let mut plugins: Vec<&str> = RULES.iter().filter_map(|r| r.plugin).collect();
    apps.sort_unstable();
    apps.dedup();
    plugins.sort_unstable();
    plugins.dedup();
    (apps, plugins)
}

/// Skill names the map refers to.
pub fn referenced_skills() -> Vec<&'static str> {
    let mut v: Vec<&str> = RULES.iter().filter_map(|r| r.skill).collect();
    v.sort_unstable();
    v.dedup();
    v
}

fn to_suggest(r: &Rule) -> Suggest {
    Suggest {
        key: r.key.into(),
        title: r.title.into(),
        app_hint: r.app.map(Into::into),
        plugin_hint: r.plugin.map(Into::into),
        skill: r.skill.map(Into::into),
    }
}

/// `https://User@Docs.Google.com:443/spreadsheets/d/x?y` → (`docs.google.com`, `/spreadsheets/d/x`).
fn split_host_path(s: &str) -> Option<(String, Option<String>)> {
    let s = s.trim();
    let rest = s.split_once("://").map_or(s, |(_, r)| r);
    let (authority, path) = match rest.find(['/', '?', '#']) {
        Some(i) => (&rest[..i], Some(&rest[i..])),
        None => (rest, None),
    };
    let authority = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = authority.split(':').next().unwrap_or("").trim_end_matches('.').to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host).to_owned();
    if host.is_empty() {
        return None;
    }
    let path = path.filter(|p| p.starts_with('/')).map(|p| p.split(['?', '#']).next().unwrap_or("").to_owned());
    Some((host, path))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(b: Option<&str>, h: Option<&str>) -> Option<String> {
        suggestion_for(b, h).map(|s| s.key)
    }
    fn title(b: Option<&str>, h: Option<&str>) -> Option<String> {
        suggestion_for(b, h).map(|s| s.title)
    }

    #[test]
    fn google_hosts_and_paths() {
        assert_eq!(key(None, Some("mail.google.com")), Some("gmail".into()));
        assert_eq!(key(None, Some("calendar.google.com")), Some("google-calendar".into()));
        assert_eq!(title(None, Some("https://docs.google.com/spreadsheets/d/abc/edit#gid=0")), Some("Google Sheets".into()));
        assert_eq!(title(None, Some("https://docs.google.com/document/d/abc")), Some("Google Docs".into()));
        assert_eq!(title(None, Some("docs.google.com/presentation/d/1")), Some("Google Slides".into()));
        assert_eq!(title(None, Some("docs.google.com")), Some("Google Drive".into()));
        assert_eq!(key(None, Some("drive.google.com")), Some("google-drive".into()));
        assert_eq!(key(None, Some("www.google.com")), None);
        assert_eq!(key(None, Some("google.com")), None);
        let s = suggestion_for(None, Some("mail.google.com")).unwrap();
        assert_eq!(s.app_hint.as_deref(), Some("Gmail"));
        assert_eq!(s.skill.as_deref(), Some("gmail"));
        assert_eq!(s.plugin_hint.as_deref(), Some("gmail"));
    }

    #[test]
    fn bundles_win_and_hosts_match_subdomains() {
        assert_eq!(key(Some("com.tinyspeck.slackmacgap"), Some("github.com")), Some("slack".into()));
        assert_eq!(key(Some("com.google.Chrome"), Some("https://acme.slack.com/archives/C1")), Some("slack".into()));
        assert_eq!(key(Some("md.obsidian"), None), Some("obsidian".into()));
        assert_eq!(suggestion_for(Some("md.obsidian"), None).unwrap().app_hint, None);
        assert_eq!(key(Some("notion.id"), None), Some("notion".into()));
        assert_eq!(key(None, Some("https://WWW.Notion.so/page")), Some("notion".into()));
        assert_eq!(key(None, Some("acme.notion.site")), Some("notion".into()));
        assert_eq!(title(None, Some("https://acme.atlassian.net/wiki/spaces/X")), Some("Confluence".into()));
        assert_eq!(title(None, Some("https://acme.atlassian.net/browse/KITE-1")), Some("Jira".into()));
        assert_eq!(key(None, Some("linear.app")), Some("linear".into()));
        assert_eq!(key(None, Some("open.spotify.com")), Some("spotify".into()));
        assert_eq!(key(Some("com.culturedcode.ThingsMac"), None), Some("things".into()));
        assert_eq!(key(Some("com.microsoft.teams2"), None), Some("teams".into()));
        assert_eq!(key(None, Some("acme.lightning.force.com")), Some("salesforce".into()));
        assert_eq!(key(None, Some("user:pw@github.com:443")), Some("github".into()));
    }

    #[test]
    fn no_false_positives() {
        assert_eq!(key(None, None), None);
        assert_eq!(key(Some(""), Some("")), None);
        assert_eq!(key(None, Some("notgithub.com")), None, "suffix must be a whole label");
        assert_eq!(key(None, Some("slack.com.evil.example")), None);
        assert_eq!(key(Some("com.apple.Safari"), Some("example.com")), None);
    }

    #[test]
    fn app_name_matching() {
        let s = suggestion_for(None, Some("outlook.office.com")).unwrap();
        assert!(s.matches_app_name("Outlook Email"));
        assert!(s.matches_app_name("Microsoft Outlook Email"));
        assert!(!s.matches_app_name("Microsoft Outlook Calendar"));
        assert!(!s.matches_app_name("Gmail"));
        let g = suggestion_for(None, Some("calendar.google.com")).unwrap();
        assert!(g.matches_app_name("Google Calendar"));
        assert!(!g.matches_app_name("Google Drive"));
        assert!(suggestion_for(None, Some("gitlab.com")).unwrap().matches_app_name("GitLab (Beta)"));
        let a = suggestion_for(None, Some("acme.atlassian.net")).unwrap();
        assert!(a.matches_app_name("Atlassian"));
        assert!(!a.matches_app_name("Atlassian Rovo (Legacy)"));
        let z = suggestion_for(Some("us.zoom.xos"), None).unwrap();
        assert!(z.matches_app_name("Zoom") && !z.matches_app_name("ZoomInfo"));
        assert!(suggestion_for(None, Some("monday.com")).unwrap().matches_app_name("monday.com"));
        assert!(suggestion_for(None, Some("teams.microsoft.com")).unwrap().matches_app_name("Microsoft Teams"));
        assert!(!suggestion_for(Some("md.obsidian"), None).unwrap().matches_app_name("Obsidian"));
        assert_eq!(normalize_app_name("Microsoft"), "microsoft");
    }

    #[test]
    fn keys_are_unique_per_rule_group() {
        let keys = known_keys();
        let mut sorted = keys.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), keys.len(), "rules for one key must be adjacent");
    }
}

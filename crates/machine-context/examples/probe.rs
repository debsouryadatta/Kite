//! Manual check: print a gather() summary for the current front app, with timings.
//!
//!   cargo run -p machine-context --example probe                    # front app now
//!   cargo run -p machine-context --example probe -- --delay 3       # switch apps first
//!   cargo run -p machine-context --example probe -- --rect 0,0,800,400
//!   cargo run -p machine-context --example probe -- --doc /path/to/file.pdf
//!   cargo run -p machine-context --example probe -- --render         # the prompt lines (truncated)
//!
//! Text from documents/pages is shown only up to 80 chars. Read-only: changes nothing.

use std::time::{Duration, Instant};

use machine_context::{GatherOpts, elements_in_rect, gather, read_document, render_for_prompt, secure_field_focused};

fn short(s: &str, n: usize) -> String {
    let one: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= n { one } else { format!("{}…", one.chars().take(n).collect::<String>()) }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    if let Some(d) = arg("--delay").and_then(|d| d.parse::<u64>().ok()) {
        println!("waiting {d}s — bring the app you want to inspect to the front…");
        std::thread::sleep(Duration::from_secs(d));
    }
    println!("accessibility trusted: {}", machine_context::accessibility_trusted());

    if let Some(p) = arg("--doc") {
        let t = Instant::now();
        match read_document(std::path::Path::new(&p), 6000) {
            Ok(d) => println!(
                "read_document: {:?} {} chars_total={} pages={:?} est={} in {:?}\n  text: {:?}",
                d.kind,
                d.path.display(),
                d.chars_total,
                d.pages,
                d.estimated,
                t.elapsed(),
                short(&d.text, 80)
            ),
            Err(e) => println!("read_document error: {e} ({:?})", t.elapsed()),
        }
        let t = Instant::now();
        let _ = read_document(std::path::Path::new(&p), 6000);
        println!("  cached re-read: {:?}", t.elapsed());
        return;
    }

    if let Some(r) = arg("--rect") {
        let v: Vec<f64> = r.split(',').filter_map(|x| x.trim().parse().ok()).collect();
        if v.len() != 4 {
            eprintln!("--rect wants x,y,w,h");
            std::process::exit(2);
        }
        let t = Instant::now();
        let els = elements_in_rect((v[0], v[1], v[2], v[3]), 40);
        println!("elements_in_rect: {} in {:?}", els.len(), t.elapsed());
        for e in els {
            println!(
                "  {:<12} {:?}{}{}  @({:.0},{:.0} {:.0}x{:.0})",
                e.role,
                short(&e.label, 60),
                e.value.map(|v| format!(" = {:?}", short(&v, 40))).unwrap_or_default(),
                e.url.map(|u| format!(" → {}", short(&u, 60))).unwrap_or_default(),
                e.frame.0,
                e.frame.1,
                e.frame.2,
                e.frame.3
            );
        }
        return;
    }

    let o = GatherOpts::default();
    let mut times = Vec::new();
    let mut last = None;
    for _ in 0..3 {
        let t = Instant::now();
        let c = gather(&o, Some(std::process::id() as i32));
        times.push(t.elapsed());
        last = Some(c);
    }
    let c = last.unwrap_or_default();
    println!("gather timings (cold, warm, warm): {:?}", times);
    println!("front: {:?} {:?} pid={:?}", c.front_app, c.front_bundle, c.front_pid);
    println!("window: {:?}", c.window_title.as_deref().map(|t| short(t, 80)));
    println!("secure field focused: {} (standalone check: {})", c.secure_field_focused, secure_field_focused());
    if let Some(d) = &c.document {
        println!(
            "document: {:?} {} chars_total={} pages={:?} est={} text: {:?}",
            d.kind,
            d.path.display(),
            d.chars_total,
            d.pages,
            d.estimated,
            short(&d.text, 80)
        );
    } else if let Some(p) = &c.document_path {
        println!("document: {p} — {:?} (access denied: {})", c.document_error, c.document_access_denied);
    }
    if let Some(p) = &c.page {
        println!(
            "page: {:?} — {:?} in {} ({} chars, truncated={})\n  text: {:?}",
            p.title.as_deref().map(|t| short(t, 80)),
            p.url,
            p.browser,
            p.text.chars().count(),
            p.truncated,
            short(&p.text, 80)
        );
    }
    if let Some(s) = &c.selection {
        println!(
            "selection: {:?} before={:?} after={:?} secure={}",
            short(&s.text, 80),
            short(&s.before, 40),
            short(&s.after, 40),
            s.secure
        );
    }
    println!("apps open ({}): {}", c.apps_open.len(), short(&c.apps_open.join(", "), 200));
    if args.iter().any(|a| a == "--render") {
        println!("--- render_for_prompt(…, 1200), each line cut to 160 chars ---");
        for l in render_for_prompt(&c, 1200) {
            println!("{}", short(&l, 160));
        }
    }
}

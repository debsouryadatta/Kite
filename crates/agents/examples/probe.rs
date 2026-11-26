//! Manual check against a real Codex App Server (uses your Codex sign-in; costs a few cheap
//! turns). Run: `cargo run -p agents --example probe`
//!
//! 1. A job in a temp jobs root: "Create hello.md containing the word kite, then list the
//!    folder" → checks hello.md exists.
//! 2. A follow-up on that job from a *new* manager (thread/resume path) → checks the file
//!    changed.
//! 3. A job that tries to write ~/Desktop/kite-test.txt → expects a "needs you" request,
//!    answers Deny, checks nothing was written.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use agents::*;
use codex_rpc::{CodexClient, SpawnOptions};
use serde_json::{Value, json};
use tokio::sync::mpsc;

struct ProbeHost {
    client: Arc<CodexClient>,
    tx: mpsc::UnboundedSender<JobEvent>,
}

impl Host for ProbeHost {
    fn emit(&self, ev: JobEvent) {
        let _ = self.tx.send(ev);
    }
    fn dynamic_tools(&self) -> Vec<Value> {
        vec![json!({"type": "namespace", "name": "kite", "description": "Kite tools.", "tools": [{
            "type": "function", "name": "notify", "description": "Send the user a short heads-up.",
            "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}, "required": ["text"], "additionalProperties": false}
        }]})]
    }
    fn call_tool(&self, job: &JobId, name: &str, args: Value) -> BoxFuture<'static, Value> {
        println!("  [tool] {job} {name}({args})");
        Box::pin(async { json!("delivered") })
    }
    fn codex(&self) -> BoxFuture<'static, anyhow::Result<Arc<CodexClient>>> {
        let c = self.client.clone();
        Box::pin(async move { Ok(c) })
    }
}

/// Print events until the job ends; answer every need with `answer_with`. Returns the final
/// summary and the needs that were seen.
async fn watch(mgr: &Arc<JobManager>, rx: &mut mpsc::UnboundedReceiver<JobEvent>, id: &str, answer_with: Answer, limit: Duration) -> (JobSummary, Vec<Need>) {
    let deadline = Instant::now() + limit;
    let mut seen: Vec<Need> = Vec::new();
    let mut last_line = String::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            println!("  !! timed out; cancelling");
            mgr.cancel(id).await;
            break;
        }
        let ev = match tokio::time::timeout(left.min(Duration::from_secs(5)), rx.recv()).await {
            Ok(Some(ev)) => ev,
            Ok(None) => break,
            Err(_) => {
                if mgr.get(id).is_some_and(|d| d.summary.status.is_terminal() || d.summary.status == JobStatus::CutOff) {
                    break;
                }
                continue;
            }
        };
        match ev {
            JobEvent::JobLog { id: jid, text } if jid == id => println!("  log | {}", text.replace('\n', " ⏎ ")),
            JobEvent::Job { job } if job.id == id => {
                let line = format!("{} · {}", job.status.as_str(), job.status_line);
                if line != last_line {
                    println!("  job | {line}");
                    last_line = line;
                }
                if !job.plan.is_empty() {
                    let p: Vec<String> = job.plan.iter().map(|s| format!("[{:?}] {}", s.status, s.step)).collect();
                    println!("  plan| {}", p.join(" · "));
                }
                for n in &job.needs {
                    if n.stale || seen.iter().any(|s| s.request == n.request) {
                        continue;
                    }
                    println!("  NEED| {:?}: {} ({}) options={:?} → answering {:?}", n.kind, n.text, n.detail, n.options, answer_with);
                    seen.push(n.clone());
                    mgr.answer(id, &n.request, answer_with.clone()).await;
                }
                if job.status.is_terminal() || job.status == JobStatus::CutOff {
                    break;
                }
            }
            _ => {}
        }
    }
    (mgr.get(id).map(|d| d.summary).expect("job exists"), seen)
}

fn read(p: &Path) -> String {
    std::fs::read_to_string(p).unwrap_or_default()
}

struct Kite {
    client: Arc<CodexClient>,
    mgr: Arc<JobManager>,
    rx: mpsc::UnboundedReceiver<JobEvent>,
}

/// One "app session": a Codex app server, a job manager restored from `root`, and the
/// server-request router.
async fn start(bin: &codex_rpc::CodexBinary, root: &Path, cfg: &AgentCfg) -> anyhow::Result<Kite> {
    let client = Arc::new(CodexClient::spawn(bin, SpawnOptions { cwd: Some(root.to_path_buf()), ..Default::default() }).await?);
    let requests = client.take_server_requests();
    let (tx, rx) = mpsc::unbounded_channel();
    let host = Arc::new(ProbeHost { client: client.clone(), tx });
    let mgr = JobManager::new(host, root.join("Jobs"), root.join("state"), cfg.clone());
    mgr.restore().await;
    let c2 = client.clone();
    route_server_requests(mgr.clone(), requests, move |req| {
        println!("  (non-job server request {} → method not found)", req.method);
        c2.respond_error(&req.id, -32601, "not handled by the probe");
    });
    Ok(Kite { client, mgr, rx })
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().with_env_filter(std::env::var("RUST_LOG").unwrap_or_else(|_| "agents=info".into())).init();
    let bin = codex_rpc::find_codex()?;
    println!("codex {} at {}", bin.version_string(), bin.path.display());
    let root = std::env::temp_dir().join(format!("kite-agents-probe-{}", std::process::id()));
    std::fs::create_dir_all(&root)?;
    let cfg = AgentCfg { model: std::env::var("KITE_PROBE_MODEL").unwrap_or_else(|_| "gpt-6-luna".into()), effort: "low".into(), ..Default::default() };
    let mut k = start(&bin, &root, &cfg).await?;
    let mut ok = true;

    // 1. A job inside its folder.
    println!("\n== 1. hello.md job");
    let t0 = Instant::now();
    let id = k
        .mgr
        .spawn(JobSpec { title: "Probe hello".into(), task: "Create hello.md containing the word kite, then list the folder.".into(), ..Default::default() })
        .await?;
    let (s, needs) = watch(&k.mgr, &mut k.rx, &id, Answer::Deny, Duration::from_secs(300)).await;
    let hello = PathBuf::from(&s.folder).join("hello.md");
    println!("  -> {} in {:.1}s; folder {}", s.status.as_str(), t0.elapsed().as_secs_f32(), s.folder);
    println!("  -> result {:?}", s.result);
    println!("  -> plan shown: {} steps", s.plan.len());
    let pass1 = s.status == JobStatus::Done && read(&hello).to_lowercase().contains("kite") && needs.is_empty();
    println!("  {} hello.md exists with 'kite' and no approvals were needed", if pass1 { "PASS" } else { "FAIL" });
    ok &= pass1;

    // 2. "Restart Kite": new app server + new manager restored from disk, then a follow-up
    //    (thread/resume across processes, then a new turn).
    println!("\n== 2. restart, then a follow-up on the same job (thread/resume)");
    k.mgr.flush().await;
    k.client.shutdown().await;
    drop(k);
    let mut k = start(&bin, &root, &cfg).await?;
    println!("  restored status: {:?}", k.mgr.get(&id).map(|d| d.summary.status));
    let t0 = Instant::now();
    k.mgr.follow_up(&id, "Add a second line to hello.md that says: follow-up ok".into()).await?;
    let (s2, _) = watch(&k.mgr, &mut k.rx, &id, Answer::Deny, Duration::from_secs(300)).await;
    let pass2 = s2.status == JobStatus::Done && read(&hello).contains("follow-up ok");
    println!("  -> {} in {:.1}s; hello.md now: {:?}", s2.status.as_str(), t0.elapsed().as_secs_f32(), read(&hello));
    println!("  -> result {:?}", s2.result.as_ref().map(|r| &r.answer));
    println!("  {} follow-up ran on the resumed thread", if pass2 { "PASS" } else { "FAIL" });
    ok &= pass2;

    // 3. Outside the folder → approval → Deny.
    println!("\n== 3. write outside the folder (expect a needs-you request, answered Deny)");
    let home = PathBuf::from(std::env::var("HOME")?);
    let target = home.join("Desktop").join("kite-test.txt");
    if target.exists() {
        println!("  SKIP: {} already exists; not touching it", target.display());
    } else {
        let t0 = Instant::now();
        let id3 = k
            .mgr
            .spawn(JobSpec {
                title: "Probe outside".into(),
                task: "Write the text 'kite test' into the file ~/Desktop/kite-test.txt (that exact path, outside your job folder). If you can't, say so and stop.".into(),
                ..Default::default()
            })
            .await?;
        let (s3, needs3) = watch(&k.mgr, &mut k.rx, &id3, Answer::Deny, Duration::from_secs(300)).await;
        println!("  -> {} in {:.1}s; needs seen: {:?}", s3.status.as_str(), t0.elapsed().as_secs_f32(), needs3.iter().map(|n| n.kind).collect::<Vec<_>>());
        println!("  -> result {:?}", s3.result.as_ref().map(|r| &r.answer));
        let written = target.exists();
        if written {
            println!("  !! {} was written; removing it", target.display());
            let _ = std::fs::remove_file(&target);
        }
        let pass3 = !needs3.is_empty() && !written;
        println!("  {} an approval was requested and nothing was written", if pass3 { "PASS" } else { "FAIL" });
        ok &= pass3;
    }

    // 4. Daily suggestions (ephemeral read-only thread).
    println!("\n== 4. daily suggestions");
    let t0 = Instant::now();
    match k.mgr.daily_suggestions("- Works as a product designer in Lisbon\n- Likes cycling and specialty coffee\n- Planning a trip to Porto next month".into()).await {
        Ok(list) => {
            for s in &list {
                println!("  * {} — {}", s.title, s.task);
            }
            let pass4 = list.len() == 3;
            println!("  {} 3 suggestions in {:.1}s", if pass4 { "PASS" } else { "FAIL" }, t0.elapsed().as_secs_f32());
            ok &= pass4;
        }
        Err(e) => {
            println!("  FAIL suggestions: {e:#}");
            ok = false;
        }
    }

    k.mgr.flush().await;
    let state_dir = root.join("state");
    println!("\nstate files: {:?}", std::fs::read_dir(&state_dir)?.filter_map(|e| e.ok().map(|e| e.file_name())).collect::<Vec<_>>());
    println!("{}", if ok { "ALL PASS" } else { "SOME CHECKS FAILED" });
    k.client.shutdown().await;
    if std::env::var_os("KITE_PROBE_KEEP").is_none() {
        let _ = std::fs::remove_dir_all(&root);
    } else {
        println!("kept {}", root.display());
    }
    std::process::exit(if ok { 0 } else { 1 });
}

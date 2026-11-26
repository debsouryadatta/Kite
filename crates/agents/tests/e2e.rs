//! End-to-end check against a real Codex App Server. Skipped unless `KITE_AGENTS_E2E=1`
//! (it uses your Codex sign-in and a cheap model turn).
//! Run: `KITE_AGENTS_E2E=1 cargo test -p agents --test e2e -- --nocapture`

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use agents::*;
use codex_rpc::{CodexClient, SpawnOptions};
use serde_json::Value;

struct H(Arc<CodexClient>);

impl Host for H {
    fn emit(&self, ev: JobEvent) {
        if let JobEvent::JobLog { text, .. } = &ev {
            println!("log | {text}");
        }
    }
    fn dynamic_tools(&self) -> Vec<Value> {
        Vec::new()
    }
    fn call_tool(&self, _job: &JobId, _name: &str, _args: Value) -> BoxFuture<'static, Value> {
        Box::pin(async { Value::Null })
    }
    fn codex(&self) -> BoxFuture<'static, anyhow::Result<Arc<CodexClient>>> {
        let c = self.0.clone();
        Box::pin(async move { Ok(c) })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn hello_job_end_to_end() {
    if std::env::var("KITE_AGENTS_E2E").as_deref() != Ok("1") {
        eprintln!("skipped (set KITE_AGENTS_E2E=1)");
        return;
    }
    let root = std::env::temp_dir().join(format!("kite-agents-e2e-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let bin = codex_rpc::find_codex().expect("codex");
    let client = Arc::new(CodexClient::spawn(&bin, SpawnOptions { cwd: Some(root.clone()), ..Default::default() }).await.expect("spawn"));
    let rx = client.take_server_requests();
    let mgr = JobManager::new(Arc::new(H(client.clone())), root.join("Jobs"), root.join("state"), AgentCfg { effort: "low".into(), ..Default::default() });
    mgr.restore().await;
    let c2 = client.clone();
    route_server_requests(mgr.clone(), rx, move |r| c2.respond_error(&r.id, -32601, "unhandled"));

    let id = mgr.spawn(JobSpec { title: "E2E hello".into(), task: "Create hello.md containing the word kite, then list the folder.".into(), ..Default::default() }).await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(300);
    let summary = loop {
        let s = mgr.get(&id).unwrap().summary;
        if !s.needs.is_empty() {
            for n in &s.needs {
                mgr.answer(&id, &n.request, Answer::Deny).await;
            }
        }
        if s.status.is_terminal() || Instant::now() > deadline {
            break s;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    };
    assert_eq!(summary.status, JobStatus::Done, "error: {:?}", summary.error);
    let hello = PathBuf::from(&summary.folder).join("hello.md");
    assert!(std::fs::read_to_string(&hello).unwrap_or_default().to_lowercase().contains("kite"));
    let r = summary.result.expect("result");
    assert!(r.artifacts.iter().any(|a| a.ends_with("hello.md")), "artifacts: {:?}", r.artifacts);
    mgr.flush().await;
    assert!(root.join("state").join(format!("{id}.json")).exists());
    client.shutdown().await;
    let _ = std::fs::remove_dir_all(&root);
}

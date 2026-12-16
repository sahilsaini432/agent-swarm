//! Orchestrator sessions. A cloud agent (Claude Code or Copilot CLI) plans
//! and divides the work. Local models (llama-server + opencode workers) write
//! the code. The Node scripts of the orchestrator skill do the run:
//! `scheduler.js` loads the models, runs the workers, verifies, merges into
//! `orch/<run>/main` and runs the fix loop.
//!
//! This module has the logic of the `orch_*` MCP tools. Each `tool_*`
//! function locks the manager only for short reads and writes. It runs git
//! and node with the lock released, so call it from a blocking thread.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Instant;

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};

use crate::config::OrchConfig;
use crate::manager::Shared;

/// The folder of the run state in a repo.
pub const STATE_DIR: &str = ".orchestrator";

/// A scheduler process that an orchestrator session started.
pub struct OrchRun {
    /// The orchestrator session. It gets the RUN REPORT.
    pub session_id: String,
    pub repo: PathBuf,
    pub run: String,
    /// The commit that the run started from, for the diff in the report.
    pub base: String,
    pub child: Child,
    pub started: Instant,
    /// The exit code of the scheduler, when it ended. -1 = no code.
    pub exit: Option<i32>,
    /// The ids of the viewer sessions of the tasks. They close after the report.
    pub tiles: Vec<String>,
    /// The RUN REPORT prompt, when it is made.
    pub report: Option<String>,
    /// A short text for the status bar, from run.json. `tick_orch` makes it.
    pub summary: String,
    pub summary_at: Option<Instant>,
}

/// Returns a short text about a run for the status bar, for example
/// "run ra · 2/5 merged · 1 running · small".
pub fn summary_of(repo: &Path, run: &str) -> Option<String> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(repo.join(STATE_DIR).join("run.json")).ok()?).ok()?;
    if v["run"] != run {
        return None;
    }
    let tasks = v["tasks"].as_object()?;
    let count = |s: &str| tasks.values().filter(|t| t["state"] == s).count();
    let mut out = format!("run {run} · {}/{} merged", count("done"), tasks.len());
    let running = v["running"].as_array().map_or(0, |a| a.len());
    if running > 0 {
        out += &format!(" · {running} running");
    }
    let stuck = count("needs-user") + count("blocked");
    if stuck > 0 {
        out += &format!(" · {stuck} need the user");
    }
    if let Some(mdl) = v["loaded"]["model"].as_str() {
        out += &format!(" · {mdl}");
    }
    Some(out)
}

/// Returns the first prompt of an orchestrator session: one line that names
/// the MCP server, then the instructions from `prompt_file`.
pub fn first_prompt(app: &str, cfg: &OrchConfig) -> Result<String> {
    let path = cfg.prompt_path();
    let text = std::fs::read_to_string(&path).with_context(|| {
        format!(
            "cannot read the orchestrator instructions `{}`. Install the orchestrator skill (node install.js), or set `prompt_file` in [orchestrator]",
            path.display()
        )
    })?;
    Ok(format!(
        "[{app}] This is an orchestrator session. The `orch_*` tools are in the MCP server `{app}`.\n\n{}",
        text.trim()
    ))
}

/// The meaning of an exit code of `scheduler.js`.
pub fn exit_meaning(code: i32) -> &'static str {
    match code {
        0 => "all tasks merged and the final check passed",
        1 => "a task needs the user or is blocked, or the final check failed",
        2 => "bad input: the plan or the repo has a problem",
        3 => "a model did not load, or the server stopped",
        4 => "another owner holds the GPU lock",
        130 => "stopped",
        _ => "the scheduler stopped with an unknown code",
    }
}

// ---- Processes (call them without the manager lock) ----

fn git(cwd: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git").args(args).current_dir(cwd).output().context("cannot start git")?;
    if !out.status.success() {
        bail!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Returns the top folder of the git repo of `cwd`.
pub fn git_root(cwd: &Path) -> Result<PathBuf> {
    git(cwd, &["rev-parse", "--show-toplevel"])
        .map(PathBuf::from)
        .map_err(|_| anyhow!("no git repository in `{}`. Ask the user, then run `git init` and make a first commit", cwd.display()))
}

/// Adds `.orchestrator/` to `info/exclude` of the repo, so the run state
/// does not show in `git status`.
fn exclude_state_dir(repo: &Path) -> Result<()> {
    let common = PathBuf::from(git(repo, &["rev-parse", "--git-common-dir"])?);
    let file = if common.is_absolute() { common } else { repo.join(common) }.join("info").join("exclude");
    let text = std::fs::read_to_string(&file).unwrap_or_default();
    let line = format!("{STATE_DIR}/");
    if !text.lines().any(|l| l.trim() == line) {
        if let Some(d) = file.parent() {
            std::fs::create_dir_all(d)?;
        }
        let sep = if text.is_empty() || text.ends_with('\n') { "" } else { "\n" };
        std::fs::write(&file, format!("{text}{sep}{line}\n"))?;
    }
    Ok(())
}

fn node(cfg: &OrchConfig, script: &str, args: &[String]) -> Command {
    let mut c = Command::new(&cfg.node);
    c.arg(cfg.scripts_dir().join(script)).args(args).envs(&cfg.env).stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: the TUI owns the console. A child must not open a window.
        c.creation_flags(0x0800_0000);
    }
    c
}

/// Runs a script to its end. Returns the exit code and the JSON summary on
/// the last line of stdout (or the plain output if it is not JSON).
fn run_script(cfg: &OrchConfig, script: &str, args: &[String]) -> Result<(i32, Value)> {
    let out = node(cfg, script, args)
        .output()
        .with_context(|| format!("cannot start `{} {script}`. Examine `node` and `scripts` in [orchestrator]", cfg.node))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let last = stdout.trim().lines().last().unwrap_or_default();
    let v = serde_json::from_str(last).unwrap_or_else(|_| {
        json!({ "output": stdout.trim(), "stderr": String::from_utf8_lossy(&out.stderr).trim() })
    });
    Ok((out.status.code().unwrap_or(-1), v))
}

/// Checks the plan, writes the prompt files and `tasks.json`. Returns the run
/// name and the start ref. Each task gives its prompt as `prompt_text`
/// (the cloud agent cannot write files) or as `prompt` (a path).
fn write_plan(repo: &Path, mut plan: Value) -> Result<(String, String)> {
    if let Value::String(s) = &plan {
        plan = serde_json::from_str(s).context("the plan is a string, but not valid JSON")?;
    }
    let obj = plan.as_object_mut().ok_or_else(|| anyhow!("the plan must be a JSON object"))?;
    let run = match obj.get("run").and_then(Value::as_str) {
        Some(r) => r.to_string(),
        None => {
            let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
            let r = format!("r{secs}");
            obj.insert("run".into(), json!(r));
            r
        }
    };
    let base = obj.get("base").and_then(Value::as_str).unwrap_or("HEAD").to_string();
    let dir = repo.join(STATE_DIR);
    let prompts = dir.join("prompts");
    std::fs::create_dir_all(&prompts)?;
    let tasks = obj
        .get_mut("tasks")
        .and_then(Value::as_array_mut)
        .filter(|t| !t.is_empty())
        .ok_or_else(|| anyhow!("the plan has no `tasks` list"))?;
    for t in tasks.iter_mut() {
        let t = t.as_object_mut().ok_or_else(|| anyhow!("each task must be a JSON object"))?;
        let id = t.get("id").and_then(Value::as_str).unwrap_or_default().to_string();
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            bail!("bad task id `{id}`: use letters, digits and `_`");
        }
        if let Some(text) = t.remove("prompt_text") {
            let text = text.as_str().unwrap_or_default().trim().to_string();
            if text.is_empty() {
                bail!("task {id}: `prompt_text` is empty");
            }
            std::fs::write(prompts.join(format!("{id}.md")), text + "\n")?;
            t.insert("prompt".into(), json!(format!("prompts/{id}.md")));
        } else if !t.contains_key("prompt") {
            bail!("task {id}: give its prompt in `prompt_text`");
        }
    }
    std::fs::write(dir.join("tasks.json"), serde_json::to_string_pretty(&plan)?)?;
    Ok((run, base))
}

/// The orchestrator session and its folder, or an error for a different session.
fn context(shared: &Shared, caller: &str) -> Result<(PathBuf, OrchConfig)> {
    let m = shared.lock().unwrap();
    let s = m.sessions.iter().find(|s| s.id == caller).ok_or_else(|| anyhow!("your session does not exist"))?;
    if !s.orchestrator {
        bail!("only an orchestrator session can use the orch_* tools");
    }
    Ok((s.cwd.clone(), m.config.orchestrator.clone()))
}

/// The repo of the last run of the session, or the repo of its folder.
fn session_repo(shared: &Shared, caller: &str, cwd: &Path) -> Result<PathBuf> {
    let last = shared.lock().unwrap().orch_runs.iter().rev().find(|r| r.session_id == caller).map(|r| r.repo.clone());
    match last {
        Some(r) => Ok(r),
        None => git_root(cwd),
    }
}

fn wrap(r: Result<String>) -> String {
    r.unwrap_or_else(|e| format!("error: {e:#}"))
}

// ---- Tools ----

/// `orch_run`: checks the plan with a dry run, then starts the scheduler.
pub fn tool_run(shared: &Shared, caller: &str, plan: Value) -> String {
    wrap((|| {
        let (cwd, cfg) = context(shared, caller)?;
        let repo = git_root(&cwd)?;
        if let Some(r) = shared.lock().unwrap().orch_runs.iter().find(|r| r.repo == repo && r.exit.is_none()) {
            bail!("run {} is still active in this repo. Use orch_status, or orch_stop", r.run);
        }
        exclude_state_dir(&repo)?;
        let (run, base_ref) = write_plan(&repo, plan)?;
        let base = git(&repo, &["rev-parse", &base_ref]).map_err(|_| anyhow!("the base `{base_ref}` is not a commit or branch"))?;
        let repo_s = repo.display().to_string();
        let (code, dry) = run_script(&cfg, "scheduler.js", &["--repo".into(), repo_s.clone(), "--dry-run".into()])?;
        if code != 0 {
            bail!("the plan has problems. Correct them and call orch_run again:\n{dry}");
        }
        let dir = repo.join(STATE_DIR);
        let out = std::fs::File::create(dir.join(format!("scheduler-{run}.out")))?;
        let err = std::fs::File::create(dir.join(format!("scheduler-{run}.err")))?;
        let args: Vec<String> = ["--repo", &repo_s, "--port", &cfg.port.to_string(), "--np", "4", "--owner", &format!("orch-{run}")]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let child = node(&cfg, "scheduler.js", &args)
            .stdout(out)
            .stderr(err)
            .spawn()
            .with_context(|| format!("cannot start `{} scheduler.js`", cfg.node))?;
        tracing::info!("orchestrator run {run} started in {repo_s} (pid {})", child.id());
        let mut m = shared.lock().unwrap();
        m.orch_runs.push(OrchRun {
            session_id: caller.to_string(),
            repo,
            run: run.clone(),
            base: base.clone(),
            child,
            started: Instant::now(),
            exit: None,
            tiles: Vec::new(),
            report: None,
            summary: format!("run {run} · starting"),
            summary_at: None,
        });
        // One read-only tile for each task, under the orchestrator session.
        let ids: Vec<String> = dry["tasks"]
            .as_array()
            .map(|t| t.iter().filter_map(|x| x["id"].as_str().map(String::from)).collect())
            .unwrap_or_default();
        let repo = m.orch_runs.last().expect("the run was pushed").repo.clone();
        let mut tiles = Vec::new();
        for id in &ids {
            match m.open_task_viewer(caller, &repo, &run, id) {
                Ok(sid) => tiles.push(sid),
                Err(e) => tracing::warn!("cannot open the viewer of task {id}: {e:#}"),
            }
        }
        m.orch_runs.last_mut().expect("the run was pushed").tiles = tiles;
        let num = m.index_of(caller).map_or(0, |i| i + 1);
        m.notify(format!("Session {num}: orchestrator run {run} started."));
        Ok(format!(
            "Run {run} started from {} on `orch/{run}/main`. The user sees each task in a tile. \
             You get a RUN REPORT prompt when the run ends. Do not poll.\nTasks: {}",
            &base[..base.len().min(7)],
            dry.get("tasks").cloned().unwrap_or_default()
        ))
    })())
}

/// Returns a compact view of `run.json`.
pub fn status_of(repo: &Path) -> Result<Value> {
    let text = std::fs::read_to_string(repo.join(STATE_DIR).join("run.json")).map_err(|_| anyhow!("this repo has no run"))?;
    let r: Value = serde_json::from_str(&text)?;
    let mut tasks = serde_json::Map::new();
    if let Some(all) = r["tasks"].as_object() {
        for (id, t) in all {
            let attempts = t["attempts"].as_array().cloned().unwrap_or_default();
            let peak = attempts.iter().filter_map(|a| a["peakCtx"].as_u64()).max().unwrap_or(0);
            tasks.insert(
                id.clone(),
                json!({ "state": t["state"], "model": t["model"], "budget": t["budget"], "peakCtx": peak,
                        "attempts": attempts.len(), "fails": t["fails"], "reason": t["reason"] }),
            );
        }
    }
    Ok(json!({
        "run": r["run"], "state": r["state"], "integration": r["integration"]["branch"],
        "model": r["loaded"]["model"], "running": r["running"], "queued": r["queued"],
        "tasks": tasks, "finalVerify": r["finalVerify"], "updatedAt": r["updatedAt"],
    }))
}

/// `orch_status`.
pub fn tool_status(shared: &Shared, caller: &str) -> String {
    wrap((|| {
        let (cwd, _) = context(shared, caller)?;
        let repo = session_repo(shared, caller, &cwd)?;
        let mut v = status_of(&repo)?;
        let m = shared.lock().unwrap();
        if let Some(r) = m.orch_runs.iter().rev().find(|r| r.repo == repo) {
            v["scheduler"] = match r.exit {
                None => json!(format!("running for {} s", r.started.elapsed().as_secs())),
                Some(c) => json!(format!("ended with exit {c}: {}", exit_meaning(c))),
            };
        }
        Ok(serde_json::to_string_pretty(&v)?)
    })())
}

/// Writes the stop file of the run. `now` stops the workers at once. Other
/// text lets the running workers finish.
pub fn write_stop(repo: &Path, mode: &str) -> Result<()> {
    std::fs::write(repo.join(STATE_DIR).join("stop"), if mode == "now" { "now" } else { "graceful" })?;
    Ok(())
}

/// `orch_stop`.
pub fn tool_stop(shared: &Shared, caller: &str, mode: &str) -> String {
    wrap((|| {
        let (cwd, _) = context(shared, caller)?;
        let repo = session_repo(shared, caller, &cwd)?;
        let active = shared.lock().unwrap().orch_runs.iter().any(|r| r.repo == repo && r.exit.is_none());
        if !active {
            bail!("no run of this session is active");
        }
        write_stop(&repo, mode)?;
        Ok(if mode == "now" {
            "The scheduler stops all workers now. You get a RUN REPORT when it has ended.".into()
        } else {
            "The scheduler starts no new job. The running workers finish first. You get a RUN REPORT when it has ended.".into()
        })
    })())
}

/// `orch_cleanup`.
pub fn tool_cleanup(shared: &Shared, caller: &str, run: &str) -> String {
    wrap((|| {
        let (cwd, cfg) = context(shared, caller)?;
        let repo = session_repo(shared, caller, &cwd)?;
        if shared.lock().unwrap().orch_runs.iter().any(|r| r.repo == repo && r.run == run && r.exit.is_none()) {
            bail!("run {run} is still active. Stop it first");
        }
        let (code, v) = run_script(&cfg, "gitops.js", &["cleanup".into(), "--repo".into(), repo.display().to_string(), "--run".into(), run.into()])?;
        if code != 0 {
            bail!("the cleanup failed: {v}");
        }
        Ok(v.to_string())
    })())
}

/// The arguments of `orch_estimate`.
pub struct EstimateArgs {
    pub level: String,
    pub files: Vec<String>,
    pub prompt_text: Option<String>,
    pub loops: Option<u32>,
    pub model: Option<String>,
}

/// `orch_estimate`.
pub fn tool_estimate(shared: &Shared, caller: &str, a: EstimateArgs) -> String {
    wrap((|| {
        let (cwd, cfg) = context(shared, caller)?;
        let repo = git_root(&cwd).unwrap_or(cwd);
        let mut args = vec!["--repo".to_string(), repo.display().to_string(), "--level".into(), a.level.to_uppercase()];
        if !a.files.is_empty() {
            args.extend(["--files".into(), a.files.join(",")]);
        }
        let tmp = std::env::temp_dir().join(format!("orch-estimate-{caller}-{}.md", std::process::id()));
        if let Some(t) = &a.prompt_text {
            std::fs::write(&tmp, t)?;
            args.extend(["--prompt".into(), tmp.display().to_string()]);
        }
        if let Some(l) = a.loops {
            args.extend(["--loops".into(), l.to_string()]);
        }
        if let Some(mdl) = &a.model {
            args.extend(["--model".into(), mdl.clone()]);
        }
        let r = run_script(&cfg, "estimate.js", &args);
        let _ = std::fs::remove_file(&tmp);
        let (code, v) = r?;
        if code != 0 {
            bail!("estimate.js failed: {v}");
        }
        Ok(v.to_string())
    })())
}

// ---- The RUN REPORT ----

/// Makes the RUN REPORT prompt. It runs git, so call it without the lock.
pub fn report(app: &str, repo: &Path, run: &str, base: &str, code: i32) -> String {
    let dir = repo.join(STATE_DIR);
    let mut s = format!("[{app}] RUN REPORT: run {run} ended with exit {code} ({}).\n", exit_meaning(code));
    let branch = format!("orch/{run}/main");
    // run.json is from this run only if the scheduler came to the start of the run.
    let state: Value = std::fs::read_to_string(dir.join("run.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .filter(|v: &Value| v["run"] == run)
        .unwrap_or(Value::Null);
    if state.is_null() {
        let out = std::fs::read_to_string(dir.join(format!("scheduler-{run}.out"))).unwrap_or_default();
        let err = std::fs::read_to_string(dir.join(format!("scheduler-{run}.err"))).unwrap_or_default();
        let tail = |t: &str| t.trim().chars().rev().take(1500).collect::<Vec<_>>().into_iter().rev().collect::<String>();
        s += &format!("The run did not start.\nScheduler output:\n{}\nScheduler errors:\n{}\n", tail(&out), tail(&err));
        return s;
    }
    s += &format!("Integration branch: {branch} (base {}).\n\nTasks:\n", &base[..base.len().min(7)]);
    if let Some(tasks) = state["tasks"].as_object() {
        for (id, t) in tasks {
            let attempts = t["attempts"].as_array().map_or(0, |a| a.len());
            let st = t["state"].as_str().unwrap_or("?");
            s += &format!("- {id} {st} · model {} · {attempts} attempt(s) · {} fail(s)", t["model"].as_str().unwrap_or("-"), t["fails"]);
            if let Some(r) = t["reason"].as_str() {
                s += &format!(" · reason: {r}");
            }
            if st != "done"
                && let Some(f) = t["feedback"].as_array().and_then(|f| f.last()).and_then(Value::as_str)
            {
                s += &format!(" · last feedback: {STATE_DIR}/{f}");
            }
            if let Some(a) = t["analysis"].as_str() {
                s += &format!(" · analysis: {STATE_DIR}/{a}");
            }
            s += "\n";
        }
    }
    let fv = &state["finalVerify"];
    s += &match fv["pass"].as_bool() {
        Some(true) => "\nFinal check: pass.\n".to_string(),
        Some(false) => format!("\nFinal check: FAIL.\n{}\n", fv["output"].as_str().unwrap_or_default()),
        None => "\nFinal check: none.\n".to_string(),
    };
    let stat = git(repo, &["diff", "--stat", &format!("{base}..{branch}")]).unwrap_or_else(|e| format!("({e})"));
    s += &format!("\n$ git diff --stat {}..{branch}\n{}\n", &base[..base.len().min(7)], if stat.is_empty() { "(no changes)" } else { &stat });
    s += &format!(
        "\nNext: review the diff (`git diff {base}...{branch}`) as in step 7 of your instructions. \
         Then report to the user and give the merge command `git merge {branch}`."
    );
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_prompt_reads_the_file_or_names_it_in_the_error() {
        let dir = std::env::temp_dir().join(format!("orch-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("p.md");
        std::fs::write(&file, "# ORCHESTRATOR SESSION\n\nRules.\n").unwrap();
        let cfg = OrchConfig { prompt_file: file.display().to_string(), ..OrchConfig::default() };
        let p = first_prompt("crew", &cfg).unwrap();
        assert!(p.starts_with("[crew] This is an orchestrator session."));
        assert!(p.ends_with("# ORCHESTRATOR SESSION\n\nRules."));
        let missing = OrchConfig { prompt_file: dir.join("none.md").display().to_string(), ..OrchConfig::default() };
        let e = format!("{:#}", first_prompt("crew", &missing).unwrap_err());
        assert!(e.contains("none.md") && e.contains("install.js"), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_plan_writes_prompt_files_and_checks_ids() {
        let dir = std::env::temp_dir().join(format!("orch-plan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let plan = json!({ "run": "r9", "base": "main", "tasks": [{ "id": "T_1", "prompt_text": "  Do X.  " }] });
        assert_eq!(write_plan(&dir, plan).unwrap(), ("r9".to_string(), "main".to_string()));
        assert_eq!(std::fs::read_to_string(dir.join(".orchestrator/prompts/T_1.md")).unwrap(), "Do X.\n");
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(dir.join(".orchestrator/tasks.json")).unwrap()).unwrap();
        assert_eq!(saved["tasks"][0]["prompt"], "prompts/T_1.md");
        assert!(saved["tasks"][0].get("prompt_text").is_none());
        // A plan as a JSON string also works. A run name is made if it is missing.
        let (run, base) = write_plan(&dir, json!(r#"{"tasks":[{"id":"A","prompt_text":"x"}]}"#)).unwrap();
        assert!(run.starts_with('r') && base == "HEAD");
        for bad in [json!({ "tasks": [] }), json!({ "tasks": [{ "id": "T-1", "prompt_text": "x" }] }), json!({ "tasks": [{ "id": "T1" }] }), json!([1])] {
            assert!(write_plan(&dir, bad.clone()).is_err(), "{bad}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The full flow with the real scripts of the orchestrator repo and its fake
    /// llama-server and fake opencode. Set ORCH_REPO to the repo folder. The
    /// default is E:/Projects/orchestrator. If the folder is missing, the test
    /// does nothing.
    #[cfg(windows)]
    #[test]
    fn run_tools_start_the_scheduler_and_queue_a_run_report() {
        use std::sync::{Arc, Mutex};
        let orch_repo = PathBuf::from(std::env::var("ORCH_REPO").unwrap_or_else(|_| "E:/Projects/orchestrator".into()));
        if !orch_repo.join("skill/scripts/scheduler.js").exists() {
            eprintln!("skip: no orchestrator repo at {}", orch_repo.display());
            return;
        }
        let tmp = std::env::temp_dir().join(format!("asm-orch-run-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let (repo, models, state) = (tmp.join("repo"), tmp.join("models"), tmp.join("state"));
        for d in [&repo, &models, &state] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(models.join("small.gguf"), "x").unwrap();
        std::fs::write(tmp.join("Models.md"), "### Small
```bash
./llama-server -m small.gguf --alias small -c 100000 --jinja
```
").unwrap();
        std::fs::write(tmp.join("roles.json"), r#"{"small":{"role":"rank","rank":3}}"#).unwrap();
        std::fs::write(tmp.join("prompt.md"), "# ORCHESTRATOR SESSION
").unwrap();
        std::fs::write(
            repo.join("check.js"),
            "const fs=require('fs');process.exit(fs.existsSync(process.argv[2])?0:1);
",
        )
        .unwrap();
        for args in [&["init", "-q"][..], &["add", "-A"], &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "init"]] {
            git(&repo, args).unwrap();
        }
        let p = |x: &Path| x.display().to_string().replace('\\', "/");
        let cfg = crate::config::Config::parse(&format!(
            r#"
[orchestrator]
scripts = "{scripts}"
prompt_file = "{prompt}"
port = {port}
env = {{ ORCHESTRATOR_HOME = "{state}", ORCH_MODELS_DIR = "{models}", ORCH_MODEL_MD = "{md}", ORCH_ROLES = "{roles}", ORCH_LLAMA_SERVER = "{llama}", ORCH_OPENCODE = "{oc}", ORCH_FAKE_GPU = "10000,32000", FAKE_LOAD_MS = "200" }}
[[provider]]
name = "os"
command = "cmd"
args = ["/q", "/k", "prompt $G"]
mcp_config = '{{"url":"{{mcp_url}}"}}'
orchestrator = true
[[provider]]
name = "plain"
command = "cmd"
args = ["/q", "/k", "prompt $G"]
"#,
            scripts = p(&orch_repo.join("skill/scripts")),
            prompt = p(&tmp.join("prompt.md")),
            port = 19500 + std::process::id() % 400,
            state = p(&state),
            models = p(&models),
            md = p(&tmp.join("Models.md")),
            roles = p(&tmp.join("roles.json")),
            llama = p(&orch_repo.join("test/fake-llama-server.js")),
            oc = p(&orch_repo.join("test/fake-opencode.js")),
        ))
        .unwrap();
        let shared: Shared = Arc::new(Mutex::new(crate::manager::Manager::new("asmrun".into(), cfg, "http://127.0.0.1:9".into())));
        {
            let mut m = shared.lock().unwrap();
            m.start_orchestrator("os", Some(repo.clone()), true).unwrap();
            m.create("plain", Some(repo.clone())).unwrap();
        }

        // Only an orchestrator session can use the tools.
        assert!(tool_status(&shared, "s2").contains("only an orchestrator session"));
        // A plan with a problem returns the problems of the dry run.
        let bad = tool_run(&shared, "s1", json!({ "run": "rbad", "tasks": [{ "id": "T1", "model": "nope", "budget": 16384, "prompt_text": "x" }] }));
        assert!(bad.contains("the plan has problems"), "{bad}");

        let est = tool_estimate(&shared, "s1", EstimateArgs { level: "s".into(), files: vec!["check.js".into()], prompt_text: Some("Do X.".into()), loops: None, model: None });
        assert!(est.contains("\"budget\""), "{est}");

        let plan = json!({ "run": "ra", "verify": "node check.js T1.txt", "tasks": [
            { "id": "T1", "kind": "code", "model": "small", "budget": 16384, "prompt_text": "EDIT:T1.txt", "verify": "node check.js T1.txt", "files_write": ["T1.txt"] } ] });
        let started = tool_run(&shared, "s1", plan.clone());
        assert!(started.starts_with("Run ra started"), "{started}");
        assert!(tool_run(&shared, "s1", plan).contains("still active"));
        assert!(std::fs::read_to_string(repo.join(".git/info/exclude")).unwrap().contains(".orchestrator/"));
        {
            // A read-only viewer tile for the task, under the orchestrator session.
            let m = shared.lock().unwrap();
            assert_eq!(m.sessions.len(), 3);
            let v = &m.sessions[2];
            assert!(v.read_only && v.parent.as_deref() == Some("s1"));
            assert_eq!(m.list()[2].role.as_deref(), Some("viewer"));
            assert_eq!(m.orch_runs[0].tiles, vec![v.id.clone()]);
        }

        // Wait for the RUN REPORT on the queue of the orchestrator session.
        let t0 = Instant::now();
        let report = loop {
            {
                let mut m = shared.lock().unwrap();
                m.tick_orch();
                if let Some(q) = m.sessions[0].queue.iter().find(|q| q.contains("RUN REPORT")) {
                    break q.clone();
                }
            }
            assert!(t0.elapsed().as_secs() < 120, "no RUN REPORT");
            std::thread::sleep(std::time::Duration::from_millis(200));
        };
        assert!(report.starts_with("[asmrun] RUN REPORT: run ra ended with exit 0"), "{report}");
        assert!(report.contains("- T1 done · model small · 1 attempt(s)"), "{report}");
        assert!(report.contains("Final check: pass.") && report.contains("T1.txt"), "{report}");
        assert!(report.contains("git merge orch/ra/main"), "{report}");
        {
            // The viewer shows the task and puts its state in the title.
            let t0 = Instant::now();
            loop {
                let (head, text) = {
                    let m = shared.lock().unwrap();
                    (m.sessions[2].heading().unwrap_or_default(), m.sessions[2].output_text(60))
                };
                if head.contains("merged") && text.contains("edited T1.txt") {
                    assert!(head.starts_with("T1 · new · small"), "{head}");
                    break;
                }
                assert!(t0.elapsed().as_secs() < 15, "viewer: {head}\n{text}");
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            // The tile stays while the report waits. It closes when the report goes to the agent.
            let mut m = shared.lock().unwrap();
            m.tick_orch();
            assert_eq!(m.sessions.len(), 3);
            m.sessions[0].queue.retain(|q| !q.contains("RUN REPORT"));
            m.tick_orch();
            assert_eq!(m.sessions.len(), 2, "the viewer closed");
            assert!(m.orch_runs[0].tiles.is_empty());
        }

        let st: Value = serde_json::from_str(&tool_status(&shared, "s1")).unwrap();
        assert_eq!(st["tasks"]["T1"]["state"], "done");
        assert!(st["scheduler"].as_str().unwrap().contains("exit 0"));
        assert!(tool_stop(&shared, "s1", "now").contains("no run"));
        let clean = tool_cleanup(&shared, "s1", "ra");
        assert!(clean.contains("orch/ra/main"), "{clean}");

        // A second run whose worker never ends. A close of the orchestrator session stops it.
        shared.lock().unwrap().config.orchestrator.env.insert("FAKE_OC_MODE".into(), "slow".into());
        let plan = json!({ "run": "rb", "base": "orch/ra/main", "tasks": [
            { "id": "T2", "model": "small", "budget": 16384, "prompt_text": "EDIT:T2.txt", "verify": "node check.js T2.txt" } ] });
        let started = tool_run(&shared, "s1", plan);
        assert!(started.starts_with("Run rb started"), "{started}");
        let viewer = shared.lock().unwrap().orch_runs[1].tiles[0].clone();
        let t0 = Instant::now();
        loop {
            let badge = {
                let mut m = shared.lock().unwrap();
                m.tick_orch();
                m.orch_badge(&viewer).unwrap_or_default()
            };
            if badge.contains("1 running") {
                assert!(badge.starts_with("run rb · 0/1 merged"), "{badge}");
                break;
            }
            assert!(t0.elapsed().as_secs() < 30, "the worker did not start: {badge}");
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        {
            let mut m = shared.lock().unwrap();
            assert_eq!(m.orch_badge("s1"), m.orch_badge(&viewer));
            assert_eq!(m.active_orch_runs(), 1);
            m.close(0);
            assert_eq!(std::fs::read_to_string(repo.join(".orchestrator/stop")).unwrap(), "now");
        }
        let t0 = Instant::now();
        loop {
            {
                let mut m = shared.lock().unwrap();
                m.tick_orch();
                if m.active_orch_runs() == 0 && m.index_of(&viewer).is_none() {
                    assert_eq!(m.orch_runs[1].exit, Some(130));
                    break;
                }
            }
            assert!(t0.elapsed().as_secs() < 60, "the run did not stop");
            std::thread::sleep(std::time::Duration::from_millis(200));
        }

        shared.lock().unwrap().sessions.clear();
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn exit_codes_have_a_meaning() {
        assert!(exit_meaning(4).contains("GPU lock"));
        assert!(exit_meaning(99).contains("unknown"));
    }
}

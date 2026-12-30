// Git guard helper (docs/SELF_EVOLUTION.md §3): branch/commit/push/PR wrapper
// whose core invariant is a hard refusal to push `main` — the kernel's
// evolution loop may only ship branch + PR, never merge or touch main.

#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;

/// Hard-coded guard branches: pushing these is always refused.
const PROTECTED: &[&str] = &["main", "master"];

/// A branch name is protected when it resolves to a guard branch after stripping
/// the `refs/heads/` prefix, or when it contains `:` (refspec injection, e.g.
/// `x:main` / `HEAD:main` would push onto a protected branch).
pub fn is_protected_ref(r: &str) -> bool {
    let r = r.trim();
    if r.contains(':') {
        return true;
    }
    let bare = r.strip_prefix("refs/heads/").unwrap_or(r);
    PROTECTED.contains(&bare)
}

/// Git transport wrapper. `RealGit` shells out to git; tests use `MockGit`
/// (and never touch the network).
#[async_trait]
pub trait GitRunner: Send + Sync {
    async fn run(&self, args: &[&str]) -> anyhow::Result<String>;
}

pub struct RealGit;

#[async_trait]
impl GitRunner for RealGit {
    async fn run(&self, args: &[&str]) -> anyhow::Result<String> {
        let out = tokio::process::Command::new("git")
            .args(args)
            .output()
            .await
            .map_err(|e| anyhow::anyhow!("spawn git: {e}"))?;
        if !out.status.success() {
            anyhow::bail!(
                "git {} failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }
}

// Test-only transport double: production uses RealGit (wired via
// evolution::ship_task); MockGit exists solely for the unit tests below.
#[cfg(test)]
pub struct MockGit {
    pub calls: AtomicUsize,
    pub fail_first: AtomicUsize,
    /// Every argv the runner was asked to execute, in order.
    pub args_log: std::sync::Mutex<Vec<Vec<String>>>,
}

#[cfg(test)]
impl MockGit {
    pub fn new(fail_first: usize) -> Self {
        Self {
            calls: AtomicUsize::new(0),
            fail_first: AtomicUsize::new(fail_first),
            args_log: std::sync::Mutex::new(Vec::new()),
        }
    }

    pub fn recorded_args(&self) -> Vec<Vec<String>> {
        self.args_log.lock().unwrap().clone()
    }
}

#[cfg(test)]
#[async_trait::async_trait]
impl GitRunner for MockGit {
    async fn run(&self, args: &[&str]) -> anyhow::Result<String> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        self.args_log
            .lock()
            .unwrap()
            .push(args.iter().map(|a| a.to_string()).collect());
        if n <= self.fail_first.load(Ordering::SeqCst) {
            anyhow::bail!("transient failure #{n}");
        }
        Ok(format!("mock-git {}", args.join(" ")))
    }
}

/// Push `branch` to `remote`, retrying transient failures up to 3 attempts.
/// Pushing a protected branch (main/master) is refused before any I/O.
pub async fn push_branch(
    git: &dyn GitRunner,
    remote: &str,
    branch: &str,
) -> anyhow::Result<()> {
    if is_protected_ref(branch) {
        anyhow::bail!("git guard: refusing to push protected branch '{branch}'");
    }
    let mut last = anyhow::anyhow!("no attempts made");
    for attempt in 1..=3 {
        match git.run(&["push", remote, &format!("HEAD:{branch}")]).await {
            Ok(_) => return Ok(()),
            Err(e) => {
                tracing::warn!("git push {branch} attempt {attempt}/3 failed: {e}");
                last = e;
            }
        }
    }
    Err(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn push_refuses_main_hard() {
        let git = MockGit::new(0);
        let err = push_branch(&git, "origin", "main").await.unwrap_err();
        assert!(err.to_string().contains("refusing to push protected branch 'main'"));
        assert_eq!(git.calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn push_refuses_master_and_trims() {
        let git = MockGit::new(0);
        assert!(push_branch(&git, "origin", "master").await.is_err());
        assert!(push_branch(&git, "origin", " main ").await.is_err());
        assert_eq!(git.calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn push_succeeds_first_attempt_on_feature_branch() {
        let git = MockGit::new(0);
        push_branch(&git, "origin", "evolve/2026-12-30-retry").await.unwrap();
        assert_eq!(git.calls.load(Ordering::SeqCst), 1);
        // Assert the exact command: remote, refspec and destination — a wrong
        // remote/refspec (e.g. pushing HEAD:main) must not pass on call count.
        let args = git.recorded_args();
        assert_eq!(args.len(), 1);
        assert_eq!(args[0], vec!["push", "origin", "HEAD:evolve/2026-12-30-retry"]);
    }

    #[tokio::test]
    async fn push_retries_transient_failures() {
        let git = MockGit::new(2);
        push_branch(&git, "origin", "evolve/x").await.unwrap();
        assert_eq!(git.calls.load(Ordering::SeqCst), 3);
        for args in git.recorded_args() {
            assert_eq!(args, vec!["push", "origin", "HEAD:evolve/x"]);
        }
    }

    #[tokio::test]
    async fn push_gives_up_after_three_attempts() {
        let git = MockGit::new(10);
        let err = push_branch(&git, "origin", "evolve/x").await.unwrap_err();
        assert!(err.to_string().contains("transient failure #3"));
        assert_eq!(git.calls.load(Ordering::SeqCst), 3);
        for args in git.recorded_args() {
            assert_eq!(args, vec!["push", "origin", "HEAD:evolve/x"]);
        }
    }

    #[test]
    fn protected_ref_detection() {
        assert!(is_protected_ref("main"));
        assert!(is_protected_ref("master"));
        assert!(is_protected_ref("  main  "));
        assert!(!is_protected_ref("evolve/main"));
        assert!(!is_protected_ref("domain"));
        assert!(!is_protected_ref("mainfix"));
    }

    #[test]
    fn protected_ref_detection_full_refs() {
        assert!(is_protected_ref("refs/heads/main"));
        assert!(is_protected_ref("refs/heads/master"));
        assert!(!is_protected_ref("refs/heads/evolve/main"));
        assert!(!is_protected_ref("refs/heads/evolve/x"));
        assert!(!is_protected_ref("refs/tags/v1"));
    }

    #[test]
    fn refspec_injection_refused() {
        assert!(is_protected_ref("x:main"));
        assert!(is_protected_ref("HEAD:main"));
        assert!(is_protected_ref("refs/heads/main:refs/heads/evolve/x"));
    }

    #[tokio::test]
    async fn push_refuses_refs_heads_main() {
        let git = MockGit::new(0);
        let err = push_branch(&git, "origin", "refs/heads/main").await.unwrap_err();
        assert!(err.to_string().contains("protected branch"));
        assert_eq!(git.calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn push_refuses_refspec_injection() {
        let git = MockGit::new(0);
        assert!(push_branch(&git, "origin", "HEAD:main").await.is_err());
        assert!(push_branch(&git, "origin", "x:main").await.is_err());
        assert_eq!(git.calls.load(Ordering::SeqCst), 0);
    }
}
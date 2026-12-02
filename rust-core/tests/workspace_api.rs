//! End-to-end integration tests for `RepoSession` workspace APIs:
//! persistent per-worktree slots, recycling on remove/prune, `.gitcraft/workspace.toml` + local
//! override merging, trust gate keyed by repo path + SHA-256, collision-checked ports, and
//! standard workspace environment variables.

use std::{
    collections::HashMap,
    fs,
    net::{Ipv4Addr, TcpListener},
    path::Path,
    process::Command,
};

use gitcraft_core::RepoSession;

fn run_git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "GitCraft Tester")
        .env("GIT_AUTHOR_EMAIL", "tester@gitcraft.local")
        .env("GIT_COMMITTER_NAME", "GitCraft Tester")
        .env("GIT_COMMITTER_EMAIL", "tester@gitcraft.local")
        .output()
        .expect("failed to invoke git");
    assert!(
        out.status.success(),
        "git {:?} in {} failed:\nstderr: {}",
        args,
        dir.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn repo_with_commit() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    run_git(dir.path(), &["init", "-b", "main"]);
    run_git(dir.path(), &["config", "user.name", "GitCraft Tester"]);
    run_git(
        dir.path(),
        &["config", "user.email", "tester@gitcraft.local"],
    );
    fs::write(dir.path().join("README.md"), "hello\n").unwrap();
    run_git(dir.path(), &["add", "README.md"]);
    run_git(dir.path(), &["commit", "-m", "initial"]);
    dir
}

fn canonical(path: &Path) -> String {
    fs::canonicalize(path)
        .unwrap()
        .to_string_lossy()
        .into_owned()
}

fn env_map(vars: Vec<gitcraft_core::EnvVar>) -> HashMap<String, String> {
    vars.into_iter().map(|v| (v.name, v.value)).collect()
}

#[test]
fn slot_assignment_persists_across_branch_switches_and_recycles_on_remove_and_prune() {
    let repo = repo_with_commit();
    let parent = tempfile::tempdir().unwrap();
    let wt1 = parent.path().join("wt-alpha");
    let wt2 = parent.path().join("wt-beta");
    let wt3 = parent.path().join("wt-gamma");
    let wt4 = parent.path().join("wt-delta");

    let session = RepoSession::open(repo.path()).unwrap();

    // Default repo always has slot 0 for main checkout.
    let initial = session.list_workspaces(false).unwrap();
    assert_eq!(initial.len(), 1);
    assert_eq!(initial[0].slot, 0);
    assert!(initial[0].is_main);
    assert_eq!(initial[0].path, canonical(repo.path()));
    assert_eq!(initial[0].branch.as_deref(), Some("main"));

    // workspaces.json was persisted under <common-dir>/gitcraft/workspaces.json.
    let workspaces_json = Path::new(&session.common_dir())
        .join("gitcraft")
        .join("workspaces.json");
    assert!(workspaces_json.is_file());

    // Add two linked worktrees -> slots 1 and 2.
    session
        .add_worktree(
            wt1.to_string_lossy().into_owned(),
            Some("feat/alpha".to_owned()),
            None,
            false,
        )
        .unwrap();
    session
        .add_worktree(
            wt2.to_string_lossy().into_owned(),
            Some("feat/beta".to_owned()),
            None,
            false,
        )
        .unwrap();

    let after_add = session.list_workspaces(false).unwrap();
    assert_eq!(after_add.len(), 3);
    assert_eq!(after_add[0].slot, 0);
    assert_eq!(after_add[1].slot, 1);
    assert_eq!(after_add[1].path, canonical(&wt1));
    assert_eq!(after_add[2].slot, 2);
    assert_eq!(after_add[2].path, canonical(&wt2));

    // Switch branches inside wt2 -> slot 2 is preserved because workspaces are keyed by path.
    let wt2_session = RepoSession::open(&wt2).unwrap();
    wt2_session
        .create_branch("feat/beta-renamed".to_owned(), None, true)
        .unwrap();
    let ws2 = wt2_session.get_workspace(None).unwrap();
    assert_eq!(ws2.slot, 2);
    assert_eq!(ws2.branch.as_deref(), Some("feat/beta-renamed"));

    // Remove wt1 -> frees slot 1; adding wt3 recycles slot 1 while wt2 keeps slot 2.
    session.remove_worktree(canonical(&wt1), false).unwrap();
    session
        .add_worktree(
            wt3.to_string_lossy().into_owned(),
            Some("feat/gamma".to_owned()),
            None,
            false,
        )
        .unwrap();
    let after_remove = session.list_workspaces(false).unwrap();
    assert_eq!(after_remove.len(), 3);
    assert_eq!(after_remove[1].slot, 1);
    assert_eq!(after_remove[1].path, canonical(&wt3));
    assert_eq!(after_remove[2].slot, 2);
    assert_eq!(after_remove[2].path, canonical(&wt2));

    // Delete wt3's directory manually and prune -> frees slot 1; wt4 recycles slot 1.
    fs::remove_dir_all(&wt3).unwrap();
    session.prune_worktrees().unwrap();
    session
        .add_worktree(
            wt4.to_string_lossy().into_owned(),
            Some("feat/delta".to_owned()),
            None,
            false,
        )
        .unwrap();
    let after_prune = session.list_workspaces(false).unwrap();
    assert_eq!(after_prune.len(), 3);
    assert_eq!(after_prune[1].slot, 1);
    assert_eq!(after_prune[1].path, canonical(&wt4));
    assert_eq!(after_prune[2].slot, 2);
    assert_eq!(after_prune[2].path, canonical(&wt2));
}

#[test]
fn config_trust_gate_ports_and_env_across_worktrees() {
    let repo = repo_with_commit();

    // Bind a real loopback listener to pick an ephemeral port we know is occupied, then use
    // that exact port as `base_port` for slot 0 to verify live TCP collision avoidance.
    let occupied_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let occupied_port = occupied_listener.local_addr().unwrap().port();
    // Make sure slot 1 (`occupied_port + 10`) won't overflow u16.
    let base_port = if occupied_port > 65000 {
        41000
    } else {
        occupied_port
    };

    fs::create_dir_all(repo.path().join(".gitcraft")).unwrap();
    let repo_toml = format!(
        r#"
default_command = "opencode"
port_stride = 10

[setup]
cmd = "echo setup"

[teardown]
cmd = "echo teardown"

[services.web]
cmd = "npm run dev"
base_port = {base_port}
port_env = "PORT"
ready_path = "/health"
open_url = "http://localhost:{{port}}/app"
"#
    );
    fs::write(repo.path().join(".gitcraft/workspace.toml"), &repo_toml).unwrap();
    run_git(repo.path(), &["add", ".gitcraft/workspace.toml"]);
    run_git(repo.path(), &["commit", "-m", "add workspace config"]);

    let parent = tempfile::tempdir().unwrap();
    let wt1 = parent.path().join("feature-wt");
    let session = RepoSession::open(repo.path()).unwrap();
    session
        .add_worktree(
            wt1.to_string_lossy().into_owned(),
            Some("feat/ui".to_owned()),
            None,
            false,
        )
        .unwrap();

    // Repo config defines commands -> untrusted initially, so service ports/env are NOT emitted.
    let cfg = session.get_workspace_config(None).unwrap();
    assert!(cfg.has_repo_config);
    assert!(!cfg.has_local_override);
    assert!(cfg.requires_trust);
    assert!(!cfg.is_trusted);
    let untrusted_ws = session.get_workspace(None).unwrap();
    assert!(untrusted_ws.ports.is_empty());
    let untrusted_env = env_map(untrusted_ws.env);
    assert!(!untrusted_env.contains_key("PORT"));
    assert_eq!(untrusted_env["GITCRAFT_WORKSPACE_INDEX"], "0");
    let hash = cfg.repo_config_hash.clone().unwrap();

    // Passing a path outside this repository to get_workspace_config is rejected.
    let unrelated = tempfile::tempdir().unwrap();
    assert!(session
        .get_workspace_config(Some(unrelated.path().to_string_lossy().into_owned()))
        .is_err());

    // Trusting from main session is visible from linked worktree session too.
    session.trust_workspace_config(hash.clone()).unwrap();
    let wt1_session = RepoSession::open(&wt1).unwrap();
    let wt1_cfg = wt1_session.get_workspace_config(None).unwrap();
    assert!(!wt1_cfg.requires_trust);
    assert!(wt1_cfg.is_trusted);

    // Local override adds a second service without affecting repo config hash.
    let local_override = Path::new(&session.common_dir())
        .join("gitcraft")
        .join("workspace.toml");
    fs::write(
        &local_override,
        "[services.api]\ncmd = \"cargo run\"\nbase_port = 42000\n",
    )
    .unwrap();
    let merged_cfg = session.get_workspace_config(None).unwrap();
    assert!(merged_cfg.has_local_override);
    assert!(merged_cfg.is_trusted);
    assert_eq!(merged_cfg.services.len(), 2);

    // Inspect allocated ports and env vars for slot 0 and slot 1.
    let workspaces = session.list_workspaces(true).unwrap();
    assert_eq!(workspaces.len(), 2);

    let ws0 = &workspaces[0];
    let ws1 = &workspaces[1];
    assert_eq!(ws0.slot, 0);
    assert_eq!(ws1.slot, 1);

    let ws0_web = ws0.ports.iter().find(|p| p.service_name == "web").unwrap();
    let ws1_web = ws1.ports.iter().find(|p| p.service_name == "web").unwrap();
    if base_port == occupied_port {
        assert_ne!(ws0_web.port, occupied_port);
    }
    assert_ne!(ws0_web.port, ws1_web.port);
    assert_eq!(
        ws0_web.open_url.as_deref(),
        Some(format!("http://localhost:{}/app", ws0_web.port).as_str())
    );

    let env0 = env_map(ws0.env.clone());
    let env1 = env_map(ws1.env.clone());
    assert_eq!(env0["GITCRAFT_WORKSPACE_INDEX"], "0");
    assert_eq!(env1["GITCRAFT_WORKSPACE_INDEX"], "1");
    assert_eq!(env0["GITCRAFT_WORKTREE_PATH"], canonical(repo.path()));
    assert_eq!(env1["GITCRAFT_WORKTREE_PATH"], canonical(&wt1));
    assert_eq!(env0["GITCRAFT_ROOT_PATH"], canonical(repo.path()));
    assert_eq!(env1["GITCRAFT_ROOT_PATH"], canonical(repo.path()));
    assert_ne!(env0["COMPOSE_PROJECT_NAME"], env1["COMPOSE_PROJECT_NAME"]);
    assert_eq!(env0["PORT"], ws0_web.port.to_string());
    assert_eq!(env1["PORT"], ws1_web.port.to_string());
    assert!(env0.contains_key("API_PORT"));
    assert!(env1.contains_key("API_PORT"));
    assert_ne!(env0["API_PORT"], env1["API_PORT"]);

    // Revoking trust makes requires_trust true again.
    session.revoke_workspace_config_trust().unwrap();
    let revoked_cfg = session.get_workspace_config(None).unwrap();
    assert!(revoked_cfg.requires_trust);
    assert!(!revoked_cfg.is_trusted);

    drop(occupied_listener);
}

#[test]
fn workspace_rename_label_branch_and_worktree_folder() {
    let repo = repo_with_commit();

    let session = RepoSession::open(repo.path()).unwrap();
    let parent = tempfile::tempdir().unwrap();
    let wt1 = parent.path().join("wt-alpha");
    let wt1_renamed = parent.path().join("wt-beta");

    session
        .add_worktree(
            wt1.to_string_lossy().into_owned(),
            Some("feat/old".into()),
            None,
            false,
        )
        .unwrap();

    // 1. Set and clear workspace labels (persisted in workspaces.json).
    let main_path = canonical(repo.path());
    let wt1_path = canonical(&wt1);
    session
        .set_workspace_label(main_path.clone(), Some("Main Dev".into()))
        .unwrap();
    session
        .set_workspace_label(wt1_path.clone(), Some("Auth Work".into()))
        .unwrap();

    let workspaces = session.list_workspaces(false).unwrap();
    assert_eq!(workspaces[0].label.as_deref(), Some("Main Dev"));
    assert_eq!(workspaces[1].label.as_deref(), Some("Auth Work"));
    assert_eq!(workspaces[1].slot, 1);

    // Clearing via whitespace-only string resets label to None.
    session
        .set_workspace_label(main_path.clone(), Some("   ".into()))
        .unwrap();
    let workspaces = session.list_workspaces(false).unwrap();
    assert_eq!(workspaces[0].label, None);
    assert_eq!(workspaces[1].label.as_deref(), Some("Auth Work"));

    // 2. Rename the branch checked out inside the linked worktree.
    session
        .rename_branch("feat/old".into(), "feat/new".into())
        .unwrap();
    let workspaces = session.list_workspaces(false).unwrap();
    assert_eq!(workspaces[1].branch.as_deref(), Some("feat/new"));
    assert_eq!(workspaces[1].slot, 1);
    assert_eq!(workspaces[1].label.as_deref(), Some("Auth Work"));

    // 3. Move/rename the linked worktree folder on disk — preserves slot and custom label.
    let moved_path = session
        .move_worktree(wt1_path.clone(), wt1_renamed.to_string_lossy().into_owned())
        .unwrap();
    assert_eq!(moved_path, canonical(&wt1_renamed));
    assert!(!wt1.exists());
    assert!(wt1_renamed.exists());

    let workspaces = session.list_workspaces(false).unwrap();
    assert_eq!(workspaces.len(), 2);
    assert_eq!(workspaces[1].path, moved_path);
    assert_eq!(workspaces[1].slot, 1);
    assert_eq!(workspaces[1].branch.as_deref(), Some("feat/new"));
    assert_eq!(workspaces[1].label.as_deref(), Some("Auth Work"));

    // Moving the primary checkout is rejected.
    let bad_main_dest = parent.path().join("cannot-move-main");
    assert!(session
        .move_worktree(main_path, bad_main_dest.to_string_lossy().into_owned())
        .is_err());

    // Moving a locked linked worktree is rejected.
    session.lock_worktree(moved_path.clone(), None).unwrap();
    let bad_locked_dest = parent.path().join("cannot-move-locked");
    assert!(session
        .move_worktree(moved_path, bad_locked_dest.to_string_lossy().into_owned())
        .is_err());
}

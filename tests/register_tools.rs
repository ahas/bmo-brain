//! The deploy steps that register the service's tools with the tool host, run as `testbed.toml` declares them.

use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Step {
  id: &'static str,
  tool: &'static str,
  put: &'static str,
}

const STEPS: [Step; 2] = [
  Step {
    id: "register-brain-tool",
    tool: "brain",
    put: "put --service brain --placed --allow room.chat --allow brain.lessons tools/brain/.placed",
  },
  Step {
    id: "register-memory-tool",
    tool: "memory",
    put: "put --service brain --placed --allow room.tools tools/memory/.placed",
  },
];

fn declared_step(id: &str) -> String {
  let text = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("testbed.toml")).unwrap();
  let declaration: toml::Table = toml::from_str(&text).unwrap();
  let steps = declaration["deploy"]["step"].as_array().unwrap();
  let step = steps.iter().find(|step| step["id"].as_str() == Some(id)).unwrap();

  step["command"].as_str().unwrap().to_owned()
}

/// Runs `step` in a home of its own holding the named stand-ins, with `exits` for how they end.
fn registering(step: &Step, stands: &[&str], exits: &[(&str, &str)]) -> (PathBuf, Output) {
  static HOMES: AtomicUsize = AtomicUsize::new(0);

  let n = HOMES.fetch_add(1, Ordering::Relaxed);
  let home = std::env::temp_dir().join(format!("brain-register-{}-{n}", std::process::id()));

  let _ = std::fs::remove_dir_all(&home);
  std::fs::create_dir_all(&home).unwrap();

  for name in stands {
    let folder = home.join(format!(".local/share/{name}/deploy/bin"));
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/register-tools").join(name);

    std::fs::create_dir_all(&folder).unwrap();
    std::os::unix::fs::symlink(fixture, folder.join(name)).unwrap();
  }

  let ran = std::process::Command::new("sh")
    .args(["-c", &declared_step(step.id)])
    .current_dir(&home)
    .env("HOME", &home)
    .env("BMO_DATA_DIR", home.join("data"))
    .env_remove("RECEIVER_ADDRESS")
    .env_remove("RECEIVER_TOKEN")
    .envs(exits.iter().copied())
    .output()
    .unwrap();

  (home, ran)
}

fn logged(home: &Path, file: &str) -> Vec<String> {
  let text = std::fs::read_to_string(home.join(file)).unwrap_or_default();

  text.lines().map(str::to_owned).collect()
}

#[test]
fn a_machine_whose_tool_host_cannot_register_passes_and_tells_the_supervisor() {
  for step in &STEPS {
    for (stands, exits) in [
      (&["bmo-testbed"][..], &[][..]),
      (&["bmo-pocket", "bmo-testbed"][..], &[("PROBE_EXIT", "2")][..]),
    ] {
      let (home, ran) = registering(step, stands, exits);

      assert!(ran.status.success(), "{}", String::from_utf8_lossy(&ran.stderr));
      assert!(logged(&home, "put.log").is_empty());
      assert_eq!(logged(&home, "notice.log"), [format!("notice {}-tool-unregistered", step.tool)]);

      let told: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(home.join("notice.json")).unwrap()).unwrap();

      assert_eq!(told["repository"], "bmo-brain");
      assert_eq!(told["tools"], serde_json::json!([step.tool]));
      assert!(!told["why"].as_str().unwrap().is_empty());
      std::fs::remove_dir_all(home).unwrap();
    }

    for (stands, exits) in [(&[][..], &[][..]), (&["bmo-testbed"][..], &[("NOTICE_EXIT", "1")][..])] {
      let (home, ran) = registering(step, stands, exits);

      assert!(ran.status.success(), "a notice that cannot be given holds no deployment back");
      std::fs::remove_dir_all(home).unwrap();
    }
  }
}

#[test]
fn a_tool_host_that_takes_the_options_registers_the_tool_and_its_failure_fails_the_step() {
  for step in &STEPS {
    let (home, ran) = registering(step, &["bmo-pocket", "bmo-testbed"], &[]);

    assert!(ran.status.success(), "{}", String::from_utf8_lossy(&ran.stderr));
    assert_eq!(logged(&home, "put.log"), [step.put]);
    assert!(logged(&home, "notice.log").is_empty());
    std::fs::remove_dir_all(home).unwrap();

    let (home, ran) = registering(step, &["bmo-pocket", "bmo-testbed"], &[("PUT_EXIT", "1")]);

    assert!(!ran.status.success());
    assert!(logged(&home, "notice.log").is_empty());
    std::fs::remove_dir_all(home).unwrap();
  }
}

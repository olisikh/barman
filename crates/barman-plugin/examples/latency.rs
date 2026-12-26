use barman_plugin::load_parallel_with_cache_root;
use std::{
    env, fs,
    process::Command,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args().skip(1).collect();
    let plugin_count = args
        .first()
        .map(|n| n.parse())
        .transpose()?
        .unwrap_or(16usize);
    let callback_iterations = args
        .get(1)
        .map(|n| n.parse())
        .transpose()?
        .unwrap_or(1_000usize);
    let root = env::temp_dir().join(format!(
        "barman-latency-{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    ));
    fs::create_dir_all(&root)?;
    let _guard = TempDir(root.clone());
    let lua = r#"
return {
  items = { { id = "tick", content = { type = "text", text = "ready" } } },
  on_event = function(event) return { { id = "tick", content = { type = "text", text = event.type } } } end,
  shutdown = function() end,
}
"#;
    let mut inputs = Vec::with_capacity(plugin_count);
    for i in 0..plugin_count {
        let path = root.join(format!("plugin-{i}"));
        fs::create_dir_all(&path)?;
        fs::write(
            path.join("plugin.toml"),
            format!("id = \"bench-{i}\"\nversion = \"0.0.0\"\napi_version = 1\n"),
        )?;
        fs::write(path.join("init.lua"), lua)?;
        inputs.push((path, None));
    }

    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    let startup_started = Instant::now();
    let cache_root = root.join("cache");
    let mut handles = load_parallel_with_cache_root(inputs, workers, &cache_root)
        .into_iter()
        .collect::<Result<Vec<_>, _>>()?;
    let startup = startup_started.elapsed();

    let callback_started = Instant::now();
    for _ in 0..callback_iterations {
        for handle in &handles {
            let updates = handle.event("tick")?;
            assert_eq!(updates.len(), 1);
        }
    }
    let callback_elapsed = callback_started.elapsed();
    let callback_count = plugin_count.saturating_mul(callback_iterations);

    println!("Barman repeatable Lua latency fixture");
    println!(
        "machine: {}",
        sysctl("hw.model").unwrap_or_else(|| "unavailable".into())
    );
    println!(
        "cpu: {}",
        sysctl("machdep.cpu.brand_string").unwrap_or_else(|| "unavailable".into())
    );
    println!("os/arch: {}/{}", env::consts::OS, env::consts::ARCH);
    println!("logical workers: {workers}");
    println!("plugins: {plugin_count}");
    println!(
        "startup wall time: {:.3} ms ({:.3} ms/plugin)",
        startup.as_secs_f64() * 1_000.0,
        startup.as_secs_f64() * 1_000.0 / plugin_count.max(1) as f64
    );
    println!("callback invocations: {callback_count}");
    println!(
        "callback total: {:.3} ms; mean round-trip: {:.3} us/invocation",
        callback_elapsed.as_secs_f64() * 1_000.0,
        callback_elapsed.as_secs_f64() * 1_000_000.0 / callback_count.max(1) as f64
    );

    for handle in &mut handles {
        let _ = handle.shutdown();
    }
    Ok(())
}

fn sysctl(key: &str) -> Option<String> {
    let output = Command::new("sysctl").args(["-n", key]).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

struct TempDir(std::path::PathBuf);
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

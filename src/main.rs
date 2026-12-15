#![forbid(unsafe_code)]
//! SigmaOS-adaptive-server — server fleet management CLI.
//!
//! Commands:
//!   add <id> <name> <type>      register a server
//!   list                        list servers
//!   start|stop|restart <id>     change server state
//!   health                      run health checks
//!   stats                       show manager statistics
//!
//! State: `--file PATH`, `$SIGMAOS_ADAPTIVE_SERVER_FILE`, else
//! `$XDG_STATE_HOME/sigmaos/adaptive-server.json`.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use sigmaos_adaptive_server::{
    AdaptiveServer, AdaptiveServerManager, ResourceAllocation, ServerMetrics, ServerState,
    ServerType, TargetMetrics,
};

fn fail(msg: impl std::fmt::Display) -> ExitCode {
    eprintln!("sigmaos-adaptive-server: {msg}");
    ExitCode::FAILURE
}

const USAGE: &str = "usage: sigmaos-adaptive-server [--file PATH] <command>\n\
         \n\
         commands:\n\
         \x20 add <id> <name> <web|app|db|file|mail|proxy|lb|cache>\n\
         \x20 list\n\
         \x20 start|stop|restart <id>\n\
         \x20 health\n\
         \x20 stats";

fn usage() -> ! {
    eprintln!("{USAGE}");
    std::process::exit(2);
}

fn help() -> ! {
    println!("{USAGE}");
    std::process::exit(0);
}

fn state_path(args: &[String]) -> Result<(PathBuf, Vec<String>), ExitCode> {
    let mut path = std::env::var("SIGMAOS_ADAPTIVE_SERVER_FILE")
        .map(PathBuf::from)
        .ok()
        .or_else(|| {
            std::env::var("XDG_STATE_HOME")
                .ok()
                .map(|d| PathBuf::from(d).join("sigmaos/adaptive-server.json"))
        })
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .map(|h| PathBuf::from(h).join(".local/state/sigmaos/adaptive-server.json"))
        })
        .unwrap_or_else(|| PathBuf::from("adaptive-server.json"));
    let mut rest = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--file" {
            match it.next() {
                Some(p) => path = PathBuf::from(p),
                None => return Err(fail("--file requires a path")),
            }
        } else {
            rest.push(a.clone());
        }
    }
    Ok((path, rest))
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn parse_type(s: &str) -> Option<ServerType> {
    Some(match s.to_ascii_lowercase().as_str() {
        "web" => ServerType::Web,
        "app" | "application" => ServerType::Application,
        "db" | "database" => ServerType::Database,
        "file" => ServerType::File,
        "mail" => ServerType::Mail,
        "proxy" => ServerType::Proxy,
        "lb" | "loadbalancer" | "load-balancer" => ServerType::LoadBalancer,
        "cache" => ServerType::Cache,
        _ => return None,
    })
}

fn type_name(t: &ServerType) -> &'static str {
    match t {
        ServerType::Web => "web",
        ServerType::Application => "app",
        ServerType::Database => "db",
        ServerType::File => "file",
        ServerType::Mail => "mail",
        ServerType::Proxy => "proxy",
        ServerType::LoadBalancer => "lb",
        ServerType::Cache => "cache",
    }
}

fn state_name(s: &ServerState) -> &'static str {
    match s {
        ServerState::Starting => "starting",
        ServerState::Running => "running",
        ServerState::Stopping => "stopping",
        ServerState::Stopped => "stopped",
        ServerState::Failed => "failed",
        ServerState::Maintenance => "maintenance",
    }
}

fn new_server(id: &str, name: &str, t: ServerType) -> AdaptiveServer {
    AdaptiveServer {
        id: id.to_string(),
        name: name.to_string(),
        server_type: t,
        state: ServerState::Stopped,
        resources: ResourceAllocation {
            cpu_cores: 2,
            memory_mb: 4096,
            storage_gb: 50,
            network_mbps: 1000,
            gpu_count: 0,
        },
        metrics: ServerMetrics {
            cpu_usage: 0.0,
            memory_usage: 0.0,
            disk_usage: 0.0,
            network_usage: 0.0,
            request_rate: 0.0,
            response_time: 0.0,
            error_rate: 0.0,
            active_connections: 0,
            timestamp: now(),
        },
        target_metrics: TargetMetrics {
            cpu_usage: 70.0,
            memory_usage: 80.0,
            response_time: 200.0,
            error_rate: 1.0,
        },
        adaptation_rules: Vec::new(),
        last_adaptation: 0,
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        help();
    }
    let (path, rest) = match state_path(&args) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let Some((cmd, cmd_args)) = rest.split_first() else {
        usage();
    };
    let mut mgr = match AdaptiveServerManager::load_from(&path) {
        Ok(m) => m,
        Err(e) => return fail(format!("cannot load {}: {e}", path.display())),
    };
    let mut dirty = false;

    let code = match cmd.as_str() {
        "add" => {
            let (Some(id), Some(name), Some(t)) =
                (cmd_args.first(), cmd_args.get(1), cmd_args.get(2))
            else {
                return fail("usage: add <id> <name> <type>");
            };
            let Some(t) = parse_type(t) else {
                return fail("invalid server type");
            };
            mgr.add_server(new_server(id, name, t));
            dirty = true;
            ExitCode::SUCCESS
        }
        "list" => {
            for s in mgr.servers.values() {
                println!(
                    "{}\t{}\t{}\t{}\tcpu:{}% mem:{}%",
                    s.id,
                    s.name,
                    type_name(&s.server_type),
                    state_name(&s.state),
                    s.metrics.cpu_usage,
                    s.metrics.memory_usage
                );
            }
            ExitCode::SUCCESS
        }
        "start" | "stop" | "restart" => {
            let Some(id) = cmd_args.first() else {
                return fail(format!("usage: {cmd} <id>"));
            };
            let ok = match cmd.as_str() {
                "start" => mgr.start_server(id),
                "stop" => mgr.stop_server(id),
                _ => mgr.restart_server(id),
            };
            if ok {
                dirty = true;
                ExitCode::SUCCESS
            } else {
                fail(format!("no such server or bad transition: {id}"))
            }
        }
        "health" => {
            for issue in mgr.perform_health_check() {
                println!("{issue}");
            }
            ExitCode::SUCCESS
        }
        "stats" => {
            let st = mgr.get_statistics();
            println!("total_servers: {}", st.total_servers);
            println!("running_servers: {}", st.running_servers);
            println!("stopped_servers: {}", st.stopped_servers);
            println!("failed_servers: {}", st.failed_servers);
            println!("total_adaptations: {}", st.total_adaptations);
            ExitCode::SUCCESS
        }
        _ => usage(),
    };

    if dirty {
        if let Err(e) = mgr.save_to(&path) {
            return fail(format!("cannot save {}: {e}", path.display()));
        }
    }
    code
}

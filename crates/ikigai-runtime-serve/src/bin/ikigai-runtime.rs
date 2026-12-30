//! `ikigai-runtime`: run apps from a Turtle declaration.
//!
//! ```text
//! ikigai-runtime serve <declaration> [--socket PATH] [--store DIR] [--config-home DIR] [--poll-ms N]
//! ikigai-runtime check <declaration> [--store DIR] [--config-home DIR]
//! ikigai-runtime list  <declaration> [--store DIR]
//! ikigai-runtime add   <file> [--store DIR]
//! ```

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use ikigai_runtime_serve::declaration::escape;
use ikigai_runtime_serve::host::stderr_log;
use ikigai_runtime_serve::{report, ConfigGrants, DeclarationFile, Host, Watch};
use ikigai_runtime_wasmtime::{parse_digest, ArtifactStore};

const USAGE: &str = "\
Usage:
  ikigai-runtime serve <declaration> [--socket PATH] [--store DIR] [--config-home DIR] [--poll-ms N]
  ikigai-runtime check <declaration> [--store DIR] [--config-home DIR]
  ikigai-runtime list <declaration> [--store DIR]
  ikigai-runtime add <file> [--store DIR]

serve  runs the declared apps on a local socket and applies the file again when it changes.
check  validates the declaration and prints what each app would hold. It serves nothing, but it
       compiles each component and runs the describe() of one that exports
       ikigai:runtime/endpoint-api, with no authority and under the fuel limit.
list   prints one line per declared app.
add    puts a component into the artifact store and prints its digest.

The socket is local only: the default is <runtime dir>/ikigai/runtime.sock. There is no network door.
The store defaults to ~/.ikigai/runtime-artifacts.
Grants are read from <config home>/runtime-grants.json; the config home defaults to $XDG_CONFIG_HOME/ikigai.
";

struct Options {
    command: String,
    target: PathBuf,
    socket: Option<PathBuf>,
    store: Option<PathBuf>,
    config_home: Option<PathBuf>,
    poll: Duration,
}

fn options() -> Result<Options, String> {
    let mut args = std::env::args_os().skip(1);
    let command = args
        .next()
        .and_then(|c| c.into_string().ok())
        .ok_or("no command given")?;
    if command == "help" || command == "--help" || command == "-h" {
        print!("{USAGE}");
        std::process::exit(0);
    }
    if !["serve", "check", "list", "add"].contains(&command.as_str()) {
        return Err(format!("\"{command}\" is not a command"));
    }
    let mut target = None;
    let mut socket = None;
    let mut store = None;
    let mut config_home = None;
    let mut poll = Duration::from_millis(500);
    while let Some(arg) = args.next() {
        let mut value = |name: &str| {
            args.next()
                .map(PathBuf::from)
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match arg.to_str() {
            Some("--socket") if command == "serve" => socket = Some(value("--socket")?),
            Some("--store") => store = Some(value("--store")?),
            Some("--config-home") if command != "add" => {
                config_home = Some(value("--config-home")?)
            }
            Some("--poll-ms") if command == "serve" => {
                let n = value("--poll-ms")?;
                let ms: u64 = n
                    .to_str()
                    .and_then(|n| n.parse().ok())
                    .filter(|ms| *ms > 0)
                    .ok_or("--poll-ms needs a whole number of milliseconds above 0")?;
                poll = Duration::from_millis(ms);
            }
            Some(flag) if flag.starts_with("--") => {
                return Err(format!("{flag} is not an option of {command}"))
            }
            _ if target.is_none() => target = Some(PathBuf::from(arg)),
            _ => return Err(format!("{command} takes one file")),
        }
    }
    Ok(Options {
        command: command.clone(),
        target: target.ok_or_else(|| format!("{command} needs a file"))?,
        socket,
        store,
        config_home,
        poll,
    })
}

fn store_of(options: &Options) -> Result<Arc<ArtifactStore>, String> {
    let store = store_dir(options)?;
    std::fs::create_dir_all(&store)
        .map_err(|e| format!("the store {} cannot be made: {e}", store.display()))?;
    Ok(Arc::new(ArtifactStore::new(store)))
}

/// The store, for `check` and `list`: read only, never made.
fn store_read(options: &Options) -> Result<Arc<ArtifactStore>, String> {
    Ok(Arc::new(ArtifactStore::new(store_dir(options)?)))
}

fn store_dir(options: &Options) -> Result<PathBuf, String> {
    let dir = match &options.store {
        Some(dir) => dir.clone(),
        None => ikigai_core::config::data_home()
            .ok_or("there is no home directory for the store; give one with --store")?
            .join("runtime-artifacts"),
    };
    Ok(dir)
}

fn grants_of(options: &Options) -> Result<ConfigGrants, String> {
    match options
        .config_home
        .clone()
        .or_else(ikigai_core::config::config_home)
    {
        Some(home) => ConfigGrants::load(&home),
        None => Ok(ConfigGrants::default()),
    }
}

fn read(path: &std::path::Path) -> Result<(DeclarationFile, String), String> {
    let file = DeclarationFile::bind(path)?;
    let text = futures::executor::block_on(file.read())?;
    Ok((file, text))
}

/// A command failed and said why (or `check` printed why the declaration cannot be served).
struct Refused;

impl From<String> for Refused {
    fn from(problem: String) -> Refused {
        eprintln!("ikigai-runtime: {}", escape(&problem));
        Refused
    }
}

fn run(options: Options) -> Result<(), Refused> {
    match options.command.as_str() {
        "add" => {
            let store = store_of(&options)?;
            let bytes = std::fs::read(&options.target)
                .map_err(|e| format!("{} cannot be read: {e}", options.target.display()))?;
            let digest = parse_digest(&format!("blake3:{}", blake3::hash(&bytes).to_hex()))
                .map_err(|e| e.to_string())?;
            store.put(&digest, &bytes).map_err(|e| {
                format!(
                    "{} was not added: {}",
                    options.target.display(),
                    ikigai_runtime_serve::declaration::plain_error(&e)
                )
            })?;
            println!("{digest}");
            Ok(())
        }
        "list" => {
            let (_, text) = read(&options.target)?;
            let declaration = ikigai_runtime_serve::parse(&text).map_err(|e| e.to_string())?;
            print!("{}", report::list(&declaration, &*store_read(&options)?));
            Ok(())
        }
        "check" => {
            let (_, text) = read(&options.target)?;
            let declaration = ikigai_runtime_serve::parse(&text).map_err(|e| e.to_string())?;
            let grants = grants_of(&options)?;
            let store = store_read(&options)?;
            // Prepare it as `serve` would (load, compile, bind, project, build the routes) and
            // serve nothing. Mounting runs the `describe()` of a component that exports
            // `ikigai:runtime/endpoint-api`, with no authority and under the fuel limit.
            let host = Host::new(Arc::clone(&store), grants.clone(), Arc::new(|_: &str| {}))?;
            let served = futures::executor::block_on(host.prepare(&text))
                .map(|_| ())
                .map_err(|r| r.reason);
            print!("{}", report::check(&declaration, &grants, &store, &served));
            if served.is_err() {
                return Err(Refused);
            }
            Ok(())
        }
        _ => Ok(serve(options)?),
    }
}

fn serve(options: Options) -> Result<(), String> {
    let log = stderr_log();
    let grants = grants_of(&options)?;
    let host = Host::new(store_of(&options)?, grants, Arc::clone(&log))?;
    let (file, text) = read(&options.target)?;
    let declaration = ikigai_runtime_serve::parse(&text).map_err(|e| e.to_string())?;
    for note in host.start_notes(&declaration) {
        log(&escape(&note));
    }
    let started = futures::executor::block_on(host.load(&text))?;
    for change in started {
        log(&escape(&change));
    }
    let socket = match options.socket {
        Some(path) => path,
        None => ikigai_ipc::default_socket_path()
            .ok_or("there is no runtime directory for the socket; give one with --socket")?
            .with_file_name("runtime.sock"),
    };
    let listener = ikigai_ipc::bind(&socket)
        .map_err(|e| format!("the socket {} cannot be bound: {e}", socket.display()))?;
    log(&format!("serving on {}", socket.display()));
    let kernel = host.kernel();
    std::thread::spawn(move || {
        if let Err(e) = ikigai_ipc::serve_shared_on(kernel, listener) {
            eprintln!("ikigai-runtime: the socket stopped serving: {e}");
            std::process::exit(1);
        }
    });
    let mut watch = Watch::new(file, &text);
    loop {
        std::thread::sleep(options.poll);
        futures::executor::block_on(watch.poll(&host));
    }
}

fn main() -> ExitCode {
    let options = match options() {
        Ok(options) => options,
        Err(problem) => {
            eprintln!("ikigai-runtime: {}.\n\n{USAGE}", escape(&problem));
            return ExitCode::from(2);
        }
    };
    match run(options) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Refused) => ExitCode::FAILURE,
    }
}

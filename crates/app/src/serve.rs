//! `boardsim run`: starts the simulation thread and the servers, and says where to look.
use crate::artwork::Artwork;
use crate::catalog;
use crate::fake::FakeSim;
use crate::machine::{self, Target};
use crate::motion::Mount;
use crate::runner;
use crate::server::{self, Site};
use crate::sim::{Builder, Built};
use crate::usb;
use crate::video::Picture;
use std::net::{IpAddr, Ipv4Addr, TcpListener};
use std::path::PathBuf;
use std::process::{Command, ExitCode};
use std::sync::{Arc, PoisonError, RwLock};

pub struct Options {
    pub port: u16,
    pub usb_port: u16,
    pub listen: Vec<IpAddr>,
    pub max_speed: bool,
    pub camera: Option<PathBuf>,
    pub fake: bool,
}

pub fn run(target: Target, options: Options) -> Result<ExitCode, String> {
    let camera = options.camera.as_deref().map(Picture::open).transpose()?.map(Arc::new);
    // Loaded once here to fail early and to get the layout, and again for every restart.
    let loaded = target.load()?;
    let faults = target.faults.clone();
    let addresses = if options.listen.is_empty() { default_addresses() } else { options.listen };
    let bind = |port: u16| -> Result<Vec<TcpListener>, String> {
        addresses
            .iter()
            .map(|a| TcpListener::bind((*a, port)).map_err(|e| format!("cannot listen on {a}, port {port}: {e}")))
            .collect()
    };
    let (pages, ports) = (bind(options.port)?, bind(options.usb_port)?);

    let builder: Builder = if options.fake {
        Box::new(move |faults| {
            let loaded = machine::load(&target.path, faults)?;
            Ok(Built {
                sim: Box::new(FakeSim::new(loaded.spec.clone())),
                spec: loaded.spec,
                merged_nets: loaded.merged_nets,
                notice: None,
            })
        })
    } else {
        target.builder()
    };
    let mount = Mount::find(&loaded.layout, &loaded.spec).unwrap_or_default();
    let handle = runner::spawn(builder, runner::Options { faults, max_speed: options.max_speed, mount })?;
    let site = Arc::new(Site {
        library: catalog::for_page(&loaded),
        handle: handle.clone(),
        layout: loaded.layout,
        routing: loaded.routing,
        artwork: RwLock::new(None),
        camera,
    });

    for listener in ports {
        let handle = handle.clone();
        std::thread::spawn(move || usb::listen(&listener, &handle));
    }
    println!("{}", loaded.spec.name);
    for address in &addresses {
        println!("  page       http://{}", socket_name(*address, options.port));
    }
    println!("  USB port   tcp {}", addresses.iter().map(|a| socket_name(*a, options.usb_port)).collect::<Vec<_>>().join(", "));
    println!("  Betaflight app: manual connection to ws://localhost:{}", options.usb_port);
    println!("Stop with Ctrl-C.");

    let servers: Vec<_> = pages
        .into_iter()
        .map(|listener| {
            let site = site.clone();
            std::thread::spawn(move || server::listen(&listener, &site))
        })
        .collect();
    match Artwork::plot(&loaded.pcb) {
        Ok(artwork) => *site.artwork.write().unwrap_or_else(PoisonError::into_inner) = Some(artwork),
        Err(error) => eprintln!("The page shows no copper and silkscreen: {error}"),
    }
    for server in servers {
        let _ = server.join(); // runs until Ctrl-C
    }
    Ok(ExitCode::SUCCESS)
}

fn socket_name(address: IpAddr, port: u16) -> String {
    match address {
        IpAddr::V4(v4) => format!("{v4}:{port}"),
        IpAddr::V6(v6) => format!("[{v6}]:{port}"),
    }
}

/// This computer, and its address in the Tailscale network when there is one.
fn default_addresses() -> Vec<IpAddr> {
    let answer = Command::new("tailscale").args(["ip", "-4"]).output().ok().filter(|o| o.status.success());
    let tailscale = answer.and_then(|o| String::from_utf8_lossy(&o.stdout).lines().next()?.trim().parse::<Ipv4Addr>().ok());
    // 100.64.0.0/10, the range Tailscale uses
    let tailscale = tailscale.filter(|a| a.octets()[0] == 100 && a.octets()[1] & 0xC0 == 64);
    [Some(Ipv4Addr::LOCALHOST), tailscale].into_iter().flatten().map(IpAddr::V4).collect()
}

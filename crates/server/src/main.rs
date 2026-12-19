//! android auto server: presents this machine to a car headunit as a phone,
//! streaming h.264 from a child process and reporting touch input on stdout.

mod audio;
mod command;
mod gadget;
mod inhibit;
mod log;
mod nmea;
mod tls;
mod uinput;
mod video;
mod web;
mod x509;

use aap::{sensors, text, Event, Options, Session, VideoMode};
use behead_link::send_when_ready;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const USAGE: &str =
    "usage: behead (--cert FILE --key FILE | --cert-dir DIR)... --video-cmd CMD [--audio-cmd CMD] [--mic-cmd CMD]
              [--audio-delay MS] [--usb UDC] [--functionfs DIR] [--listen ADDR] [--web ADDR] [--uinput] [--knob KEYS]
              [--back KEY] [--nmea-socket PATH] [--max-height LINES]
       behead teardown
       behead --version | -V

  --cert FILE      phone certificate, pem
  --key FILE       phone private key, pem, for the --cert before it
  --cert-dir DIR   every NAME.crt in DIR with its NAME.key, in name order.
                   when the headunit refuses a certificate, its next
                   connection gets the next one given. with --web, the first
                   --cert-dir is where uploaded keys are stored
  --video-cmd CMD  shell command writing annex-b h.264 to stdout.
                   {width}, {height} and {fps} are replaced with the negotiated mode
  --audio-cmd CMD  shell command writing signed little endian pcm to stdout, in real
                   time, played as the headunit's media audio. {rate}, {bits} and
                   {channels} are replaced with the negotiated format
  --audio-delay MS  hold media audio back this many milliseconds, for when the
                   sound runs ahead of the picture
  --mic-cmd CMD    shell command reading the headunit microphone as pcm on stdin,
                   with the same replacements
  --usb UDC       appear to the headunit as a usb device on this controller,
                   or on the first one found when UDC is 'auto'. needs root
  --functionfs DIR  be the android auto function mounted at DIR, of a usb
                   gadget a daemon managing the port owns. it shows the
                   accessory ids itself and binds the controller once
                   the server is ready. implies --usb auto
  --listen ADDR    tcp address to accept the headunit on (default 127.0.0.1:5277),
                   unless --usb or --functionfs is given
  --web ADDR       serve the web ui (live logs and certificate management) on ADDR
  --uinput         also deliver touch and buttons as kernel input devices,
                   'behead touchscreen' and 'behead keys'. needs /dev/uinput
  --knob KEYS      what a turn of the car's rotary knob is with --uinput:
                   'focus' for tab and shift+tab (default), 'arrows' for
                   down and up, 'scroll' for a mouse's wheel, which zooms
                   a map, 'type' for a letter at a time into whatever
                   takes text. several with , between: a long click of
                   the knob steps from one to the next
  --back KEY       what the car's back button is with --uinput: 'back'
                   (default), or 'escape', which closes a menu or a dialog
                   in applications made for a desk
  --nmea-socket PATH  offer the car's location as nmea sentences on a unix
                   socket, for a location service such as geoclue
  --max-height LINES  when the headunit asks for a taller picture than this,
                   send the largest it offers that is not, if there is one

  teardown         remove a usb gadget left behind by an earlier run
  -V, --version    print version and exit";
const VERSION: &str = env!("CARGO_PKG_VERSION");
const DEFAULT_LISTEN: &str = "127.0.0.1:5277";
const TEARDOWN_COMMAND: &str = "teardown";
const AUTO_UDC: &str = "auto";
const UNPAIRED_CERT: &str = "--cert needs a --key right after it";
const READ_BUFFER: usize = 64 * 1024;
/// pause between usb sessions, so a dying link is not retried in a tight loop
const RETRY_DELAY: Duration = Duration::from_millis(100);
/// how often a run of audio underflows is logged: a headunit reports each
/// packet it missed, which would otherwise flood the log
const UNDERFLOW_LOG_INTERVAL: Duration = Duration::from_secs(10);
const UNDERFLOW: &str = "audio: the headunit ran out of media audio";

enum Transport {
    Tcp(String),
    /// the controller, and the functionfs of a gadget another daemon owns
    Usb(String, Option<PathBuf>),
}

struct Config {
    transport: Transport,
    credentials: Vec<tls::Source>,
    video_cmd: String,
    audio_cmd: Option<String>,
    audio_delay: Duration,
    mic_cmd: Option<String>,
    web: Option<String>,
    uinput: bool,
    knob: Vec<uinput::Knob>,
    back: uinput::Back,
    nmea_socket: Option<PathBuf>,
    max_height: Option<u32>,
}

/// what this server keeps for one headunit connection
#[derive(Default)]
struct Host {
    /// bumped whenever the video stream stops, so stale encoder threads exit
    video_epoch: u64,
    /// the video command's stdin, which receives the same input lines as stdout
    video_input: Option<File>,
    /// bumped whenever media audio stops, so stale audio threads exit
    audio_epoch: u64,
    /// kernel input devices for this headunit, with --uinput
    input_devices: Option<uinput::Devices>,
    /// the --mic-cmd process, while the headunit microphone is open
    microphone: Option<audio::Microphone>,
    /// systemd-logind sleep block inhibitor held for an authenticated session
    sleep_inhibitor: Option<inhibit::Hold>,
    /// the latest sensor line of each kind, by its first word
    readings: BTreeMap<String, String>,
    underflows: Underflows,
}

/// the audio underflows not yet logged, and when one last was
#[derive(Default)]
struct Underflows {
    unlogged: u32,
    logged: Option<Instant>,
}

impl Underflows {
    /// count one, giving the line to log when one is due
    fn count(&mut self, now: Instant) -> Option<String> {
        self.unlogged += 1;
        if self.logged.is_some_and(|at| now - at < UNDERFLOW_LOG_INTERVAL) {
            return None;
        }
        let line = match self.logged {
            None => UNDERFLOW.to_string(),
            Some(_) => format!("{UNDERFLOW} {} more times", self.unlogged),
        };
        (self.unlogged, self.logged) = (0, Some(now));
        Some(line)
    }
}

type Link = behead_link::Link<tls::RustlsTls, Host>;
type Shared = behead_link::Shared<tls::RustlsTls, Host>;

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Config, String> {
    let (mut listen, mut usb, mut functionfs) = (DEFAULT_LISTEN.to_string(), None, None);
    let (mut credentials, mut cert, mut video_cmd, mut uinput) = (Vec::new(), None, None, false);
    let (mut audio_cmd, mut mic_cmd, mut web, mut nmea_socket, mut audio_delay) =
        (None, None, None, None, Duration::ZERO);
    let (mut knob, mut back, mut max_height) = (vec![uinput::Knob::default()], uinput::Back::default(), None);
    while let Some(flag) = args.next() {
        if cert.is_some() && flag != "--key" {
            return Err(UNPAIRED_CERT.into());
        }
        if flag == "--uinput" {
            uinput = true;
            continue;
        }
        let value = args.next().ok_or(format!("missing value for {flag}"))?;
        match flag.as_str() {
            "--listen" => listen = value,
            "--usb" => usb = Some(value),
            "--functionfs" => functionfs = Some(PathBuf::from(value)),
            "--cert" => cert = Some(PathBuf::from(value)),
            "--key" => {
                let cert = cert.take().ok_or("--key needs a --cert before it")?;
                credentials.push(tls::Source::Pair(cert, value.into()))
            }
            "--cert-dir" => credentials.push(tls::Source::Dir(value.into())),
            "--video-cmd" => video_cmd = Some(value),
            // a service unit passes these from its environment, where one
            // left unset comes out empty
            "--audio-cmd" => audio_cmd = Some(value).filter(|command| !command.is_empty()),
            "--mic-cmd" => mic_cmd = Some(value).filter(|command| !command.is_empty()),
            "--web" => web = Some(value).filter(|address| !address.is_empty()),
            "--audio-delay" if value.is_empty() => {}
            "--audio-delay" => {
                let ms = value.parse().map_err(|_| format!("--audio-delay takes milliseconds, not {value}"))?;
                audio_delay = Duration::from_millis(ms)
            }
            "--knob" if value.is_empty() => {}
            "--knob" => knob = value.split(',').map(str::parse).collect::<Result<_, _>>()?,
            "--back" if value.is_empty() => {}
            "--back" => back = value.parse()?,
            "--nmea-socket" => nmea_socket = Some(PathBuf::from(value)),
            "--max-height" if value.is_empty() => {}
            "--max-height" => {
                max_height = Some(value.parse().map_err(|_| format!("--max-height takes lines, not {value}"))?)
            }
            _ => return Err(format!("unknown flag {flag}")),
        }
    }
    if cert.is_some() {
        return Err(UNPAIRED_CERT.into());
    }
    if credentials.is_empty() {
        return Err("--cert and --key, or --cert-dir, is required".into());
    }
    let video_cmd = video_cmd.ok_or("--video-cmd is required")?;
    let transport = match (usb, functionfs) {
        (None, None) => Transport::Tcp(listen),
        (udc, functionfs) => Transport::Usb(udc.unwrap_or(AUTO_UDC.into()), functionfs),
    };
    Ok(Config {
        transport,
        credentials,
        video_cmd,
        audio_cmd,
        audio_delay,
        mic_cmd,
        web,
        uinput,
        knob,
        back,
        nmea_socket,
        max_height,
    })
}

/// kernel input devices matching the headunit's input services: the keys of
/// all of them, and the first touchscreen. a failure is logged rather than
/// fatal, since input still reaches stdout
fn create_input_devices(info: &aap::proto::ServiceDiscoveryResponse, dial: uinput::Dial) -> Option<uinput::Devices> {
    let inputs: Vec<_> = info.channels.iter().filter_map(|channel| channel.input_channel.as_ref()).collect();
    let merged = aap::proto::InputChannel {
        supported_keycodes: inputs.iter().flat_map(|input| input.supported_keycodes.clone()).collect(),
        touch_screen_config: inputs.iter().find_map(|input| input.touch_screen_config.clone()),
        touch_pad_config: None,
    };
    (!inputs.is_empty()).then(|| uinput::Devices::create(&merged, dial).inspect_err(|e| log::info(e)).ok())?
}

/// print input to stdout, inject it with --uinput, and hand it to the video command
fn deliver_input(host: &mut Host, event: &aap::proto::InputEvent) {
    let knob = match host.input_devices.as_mut().map(|devices| devices.deliver(event)) {
        Some(Err(e)) => {
            log::info(e);
            None
        }
        Some(Ok(line)) => line,
        None => None,
    };
    deliver_lines(host, text::input_lines(event).into_iter().chain(knob).collect());
}

/// hand one line to the video command, if it is running
fn write_to_video(host: &mut Host, line: &str) {
    let Some(input) = host.video_input.as_mut() else { return };
    // lines are far below PIPE_BUF, so each write is all or nothing
    match input.write(format!("{line}\n").as_bytes()) {
        Err(e) if e.kind() != std::io::ErrorKind::WouldBlock => host.video_input = None,
        _ => {}
    }
}

/// print input and sensor lines to stdout and hand them to the video command
fn deliver_lines(host: &mut Host, lines: Vec<String>) {
    for line in lines {
        println!("{line}");
        log::event(&line);
        write_to_video(host, &line);
    }
}

/// deliver sensor lines, and keep the latest of each kind for a video
/// command that starts later: a headunit reports a state such as night mode
/// once, when asked, which is before it shows the phone
fn deliver_readings(host: &mut Host, lines: Vec<String>) {
    for line in &lines {
        let kind = line.split(' ').next().unwrap_or_default().to_string();
        host.readings.insert(kind, line.clone());
    }
    deliver_lines(host, lines);
}

/// show the video command's pictures on this link, starting the command
/// unless the one already running serves this mode
fn start_video(shared: &Shared, host: &mut Host, config: &Config, video: &mut Option<video::Source>, mode: VideoMode) {
    if !video.as_ref().is_some_and(|source| source.serves(mode)) {
        let values = [("width", mode.width), ("height", mode.height), ("fps", mode.fps)];
        let command = command::fill(&config.video_cmd, &values);
        // the old command stops before the new one starts
        *video = None;
        *video = video::Source::start(&command, mode).inspect_err(|e| log::info(e)).ok();
    }
    host.video_input = video.as_ref().and_then(|source| source.attach(shared.clone(), host.video_epoch));
    for line in host.readings.clone().into_values() {
        write_to_video(host, &line);
    }
}

/// act on session events. returns false when the headunit asked to shut down.
fn handle(
    shared: &Shared,
    host: &mut Host,
    config: &Config,
    video: &mut Option<video::Source>,
    status: &web::SharedStatus,
    event: Event,
) -> bool {
    match event {
        Event::Authenticated => {
            log::info("headunit authenticated");
            status.lock().unwrap().authenticated = true;
            host.sleep_inhibitor = inhibit::Hold::acquire();
        }
        Event::Discovered(info) => {
            log::info(format!("headunit offers {} channels", info.channels.len()));
            text::describe_inputs(&info).into_iter().for_each(log::info);
            if config.uinput {
                let dial = uinput::Dial::new(config.knob.clone(), config.back);
                host.input_devices = create_input_devices(&info, dial);
            }
        }
        Event::VideoStarted(mode) => {
            let label = format!("{}x{}@{}", mode.width, mode.height, mode.fps);
            log::info(format!("video started {label}"));
            status.lock().unwrap().video_mode = Some(label);
            start_video(shared, host, config, video, mode);
        }
        Event::VideoStopped => {
            host.video_epoch += 1;
            host.video_input = None;
            status.lock().unwrap().video_mode = None;
            video.iter().for_each(video::Source::detach);
        }
        Event::AudioReady(format) => {
            host.audio_epoch += 1;
            let command = command::fill(config.audio_cmd.as_deref().unwrap_or_default(), &audio::values(format));
            let (shared, epoch) = (shared.clone(), host.audio_epoch);
            let delay = config.audio_delay;
            std::thread::spawn(move || audio::stream(shared, epoch, command, format, delay));
        }
        Event::AudioStarted(format) => {
            log::info(format!("audio started {}hz {} bit {} channels", format.rate, format.bits, format.channels));
        }
        Event::AudioStopped => log::info("audio stopped"),
        Event::MicrophoneOpened(format) => {
            log::info(format!("microphone open {}hz {} bit {} channels", format.rate, format.bits, format.channels));
            let command = command::fill(config.mic_cmd.as_deref().unwrap_or_default(), &audio::values(format));
            host.microphone = audio::Microphone::start(&command);
        }
        Event::MicrophoneClosed => {
            log::info("microphone closed");
            host.microphone = None;
        }
        Event::Microphone(pcm) => {
            if let Some(microphone) = host.microphone.as_mut() {
                microphone.write(&pcm);
            }
        }
        Event::AudioUnderflow => host.underflows.count(Instant::now()).into_iter().for_each(log::info),
        Event::Unexpected { channel } => {
            log::info(format!("the headunit did not expect what the phone last sent on channel {channel}"))
        }
        Event::Input(input) => deliver_input(host, &input),
        Event::Sensors(readings) => {
            readings.location.iter().for_each(nmea::publish);
            deliver_readings(host, sensors::lines(&readings));
        }
        Event::Unhandled { channel, id, body } => {
            log::info(format!("unhandled message {id:#06x} on channel {channel}"));
            deliver_lines(host, vec![text::unknown_message(channel, id, &body)]);
        }
        Event::UnknownField { channel, kind, field, value } => {
            log::info(format!("unknown field {field} in a {kind} event on channel {channel}"));
            deliver_lines(host, vec![text::unknown_field(kind, channel, field, &value)]);
        }
        Event::Shutdown => return false,
    }
    true
}

/// drive one headunit connection to completion, moving on to the next
/// certificate if the headunit refused the one presented. the video command
/// outlives the connection
fn serve(
    reader: impl Read,
    writer: impl Write + Send + 'static,
    config: &Config,
    credentials: &web::SharedCredentials,
    status: &web::SharedStatus,
    video: &mut Option<video::Source>,
) -> Result<(), String> {
    {
        let mut s = status.lock().unwrap();
        s.connected = true;
        s.authenticated = false;
        s.video_mode = None;
    }
    let options = Options {
        media_audio: config.audio_cmd.is_some(),
        microphone: config.mic_cmd.is_some(),
        max_video_height: config.max_height,
    };
    let endpoint = credentials.lock().unwrap().endpoint()?;
    let session = Session::new(endpoint, options);
    let shared: Shared = behead_link::open(session, writer, Host::default());
    let result = behead_link::serve(&shared, reader, |link, event| {
        let running = handle(&shared, &mut link.host, config, video, status, event);
        // a microphone command that exits has heard enough: the voice session ends
        if link.host.microphone.as_mut().is_some_and(audio::Microphone::ended) {
            let events = link.session.close_microphone().unwrap_or_default();
            for event in events {
                handle(&shared, &mut link.host, config, video, status, event);
            }
        }
        running
    });
    let mut link = shared.0.lock().unwrap();
    // encoder threads may hold the link a while longer; the devices and the
    // microphone command go now
    link.host.input_devices = None;
    link.host.microphone = None;
    link.host.sleep_inhibitor = None;
    video.iter().for_each(video::Source::detach);
    if link.session.tls().refused() || link.session.rejected() {
        credentials.lock().unwrap().advance();
    }
    {
        let mut s = status.lock().unwrap();
        s.connected = false;
        s.authenticated = false;
        s.video_mode = None;
    }
    result
}

fn report(result: Result<(), String>) {
    match result {
        Ok(()) => log::info("headunit disconnected"),
        Err(e) => log::info(format!("session ended: {e}")),
    }
}

fn run_tcp(
    address: &str,
    config: &Config,
    credentials: web::SharedCredentials,
    status: web::SharedStatus,
) -> Result<(), String> {
    let listener = TcpListener::bind(address).map_err(|e| format!("listen {address}: {e}"))?;
    log::info(format!("listening on {}", listener.local_addr().map_err(|e| e.to_string())?));
    let mut video = None;
    for stream in listener.incoming() {
        let stream = stream.map_err(|e| format!("accept: {e}"))?;
        // small writes, such as acks and the pictures of a still screen,
        // should not wait for nagle's algorithm
        stream.set_nodelay(true).map_err(|e| format!("nodelay: {e}"))?;
        let writer = stream.try_clone().map_err(|e| format!("clone: {e}"))?;
        log::info("headunit connected");
        report(serve(stream, writer, config, &credentials, &status, &mut video));
    }
    Ok(())
}

/// on SIGINT or SIGTERM, replace this process with `behead teardown`.
/// exec closes every endpoint file at once, which the kernel requires
/// before the gadget can be removed, and gives cleanup a single code path.
/// a gadget another daemon owns is left to it: the server just ends.
fn end_on_signal(teardown: bool) {
    // SAFETY: the set is initialised by sigemptyset before use, and blocking
    // signals before any thread is spawned makes every thread inherit the mask
    let set = unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGINT);
        libc::sigaddset(&mut set, libc::SIGTERM);
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        set
    };
    std::thread::spawn(move || {
        let mut signal = 0;
        // SAFETY: both pointers refer to live locals
        unsafe { libc::sigwait(&set, &mut signal) };
        if !teardown {
            std::process::exit(0);
        }
        let error = Command::new("/proc/self/exe").arg(TEARDOWN_COMMAND).exec();
        eprintln!("cannot run teardown: {error}");
        std::process::exit(1);
    });
}

fn run_usb(
    udc: &str,
    functionfs: Option<&Path>,
    config: &Config,
    credentials: web::SharedCredentials,
    status: web::SharedStatus,
) -> Result<(), String> {
    let udc = Some(udc).filter(|&name| name != AUTO_UDC);
    let gadget = match functionfs {
        Some(mount) => gadget::Gadget::attach(mount, udc)?,
        None => gadget::Gadget::create(udc)?,
    };
    log::info("usb gadget ready");
    let mut video = None;
    loop {
        let (reader, writer) = gadget.accept()?;
        log::info("headunit connected");
        report(serve(reader, writer, config, &credentials, &status, &mut video));
        std::thread::sleep(RETRY_DELAY);
    }
}

fn run() -> Result<(), String> {
    match std::env::args().nth(1).as_deref() {
        Some(TEARDOWN_COMMAND) => return gadget::teardown(),
        Some("-V" | "--version") => {
            println!("behead {VERSION}");
            return Ok(());
        }
        _ => {}
    }
    let config = parse_args(std::env::args().skip(1)).map_err(|e| format!("{e}\n{USAGE}"))?;
    // block signals before any background thread (web, nmea, gadget) starts
    if let Transport::Usb(_, functionfs) = &config.transport {
        end_on_signal(functionfs.is_none());
    }
    let credentials = Arc::new(Mutex::new(tls::Credentials::open(config.credentials.clone())?));
    let transport_name = match &config.transport {
        Transport::Tcp(_) => "tcp",
        Transport::Usb(_, _) => "usb",
    };
    let status = Arc::new(Mutex::new(web::Status { transport: transport_name, ..Default::default() }));
    if let Some(address) = config.web.as_deref() {
        web::listen(address, credentials.clone(), status.clone())?;
    }
    config.nmea_socket.as_deref().map_or(Ok(()), nmea::listen)?;
    match &config.transport {
        Transport::Tcp(address) => run_tcp(address, &config, credentials, status),
        Transport::Usb(udc, functionfs) => run_usb(udc, functionfs.as_deref(), &config, credentials, status),
    }
}

fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

use std::any::Any;
use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::{Arc, Mutex, Once};
use std::time::{Duration, Instant};

use eframe::egui_wgpu::{WgpuSetup, wgpu};

pub const INJECT_ENV: &str = "EGUI_BENCH_GPU_FAULT";
const RUNG_ENV: &str = "EGUI_BENCH_GPU_RUNG";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fault {
    OutOfMemory(String),
    DeviceLost(String),
    Other(String),
}

impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Fault::OutOfMemory(m) => write!(f, "the GPU is out of memory: {m}"),
            Fault::DeviceLost(m) => write!(f, "the GPU device was lost: {m}"),
            Fault::Other(m) => write!(f, "the GPU failed: {m}"),
        }
    }
}

#[derive(Debug)]
pub enum Error {
    GaveUp(Fault),
    Eframe(eframe::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::GaveUp(fault) => write!(f, "no adapter could draw the window, {fault}"),
            Error::Eframe(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for Error {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rung {
    Preferred,
    Rebuilt,
    Software,
}

const LADDER: [Rung; 3] = [Rung::Preferred, Rung::Rebuilt, Rung::Software];
const SETTLED: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Restart {
    Window,
    Process,
}

fn relaunch(index: usize) -> std::io::Result<()> {
    let mut command = std::process::Command::new(std::env::current_exe()?);
    command.args(std::env::args_os().skip(1)).env(RUNG_ENV, marker(std::process::id(), index));
    #[cfg(unix)]
    {
        Err(std::os::unix::process::CommandExt::exec(&mut command))
    }
    #[cfg(not(unix))]
    {
        command.spawn()?;
        std::process::exit(0)
    }
}

fn marker(pid: u32, index: usize) -> String {
    format!("{pid}:{index}")
}

fn marked_rung(value: &str, pid: u32) -> Option<usize> {
    let (by, index) = value.split_once(':')?;
    if cfg!(unix) && by.parse() != Ok(pid) {
        return None;
    }
    index.parse().ok()
}

fn restart_rung() -> Option<usize> {
    marked_rung(&std::env::var(RUNG_ENV).ok()?, std::process::id())
}

pub fn restarted() -> bool {
    restart_rung().is_some()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Inject {
    Oom,
    OomUnwatched,
    Lost,
}

fn injection(spec: &str, attempt: usize) -> Option<Inject> {
    match spec.split(',').nth(attempt)?.trim() {
        "oom" => Some(Inject::Oom),
        "oom-unwatched" => Some(Inject::OomUnwatched),
        "lost" => Some(Inject::Lost),
        _ => None,
    }
}

#[derive(Clone, Default)]
pub struct Watch {
    fault: Arc<Mutex<Option<Fault>>>,
}

impl Watch {
    pub fn fault(&self) -> Option<Fault> {
        self.fault.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn report(&self, fault: Fault) {
        let mut held = self.fault.lock().unwrap_or_else(|e| e.into_inner());
        if held.is_none() {
            log::error!("gpu fault: {fault}");
            *held = Some(fault);
        } else {
            log::debug!("gpu fault after the first: {fault}");
        }
    }

    pub fn attach(&self, device: &wgpu::Device, ctx: &egui::Context) {
        let (watch, repaint) = (self.clone(), ctx.clone());
        device.on_uncaptured_error(Arc::new(move |error: wgpu::Error| {
            watch.report(match error {
                wgpu::Error::OutOfMemory { source } => Fault::OutOfMemory(source.to_string()),
                other => Fault::Other(other.to_string()),
            });
            repaint.request_repaint();
        }));
        let (watch, repaint) = (self.clone(), ctx.clone());
        device.set_device_lost_callback(move |reason, message| {
            if reason != wgpu::DeviceLostReason::Destroyed {
                watch.report(Fault::DeviceLost(message));
                repaint.request_repaint();
            }
        });
    }
}

pub struct Attempt {
    pub rung: Rung,
    pub watch: Watch,
    inject: Option<Inject>,
}

impl Attempt {
    pub fn options(&self, mut options: eframe::NativeOptions) -> eframe::NativeOptions {
        let WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup else {
            return options;
        };
        let describe = setup.device_descriptor.clone();
        setup.device_descriptor = Arc::new(move |adapter| {
            let info = adapter.get_info();
            log::info!("gpu adapter: {} ({:?}, {:?})", info.name, info.device_type, info.backend);
            wgpu::DeviceDescriptor {
                memory_hints: wgpu::MemoryHints::MemoryUsage,
                ..describe(adapter)
            }
        });
        if self.rung == Rung::Software {
            setup.native_adapter_selector = Some(Arc::new(|adapters, surface| {
                adapters
                    .iter()
                    .find(|a| {
                        a.get_info().device_type == wgpu::DeviceType::Cpu
                            && surface.is_none_or(|s| a.is_surface_supported(s))
                    })
                    .cloned()
                    .ok_or_else(|| "this machine has no software adapter".to_string())
            }));
        }
        options
    }

    pub fn guard<'a>(
        &self,
        cc: &eframe::CreationContext<'_>,
        app: impl eframe::App + 'a,
    ) -> Box<dyn eframe::App + 'a> {
        if let Some(state) = &cc.wgpu_render_state
            && self.inject != Some(Inject::OomUnwatched)
        {
            self.watch.attach(&state.device, &cc.egui_ctx);
        }
        match (self.inject, &cc.wgpu_render_state) {
            (Some(Inject::Oom | Inject::OomUnwatched), Some(state)) => {
                exhaust(&state.device);
            }
            (Some(Inject::Lost), _) => self.watch.report(Fault::DeviceLost("injected".into())),
            _ => {}
        }
        Box::new(Guard { app, watch: self.watch.clone() })
    }
}

fn exhaust(device: &wgpu::Device) -> wgpu::Texture {
    let limits = device.limits();
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("injected out of memory"),
        size: wgpu::Extent3d {
            width: limits.max_texture_dimension_2d,
            height: limits.max_texture_dimension_2d,
            depth_or_array_layers: limits.max_texture_array_layers,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba32Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    })
}

struct Guard<A> {
    app: A,
    watch: Watch,
}

impl<A: eframe::App> eframe::App for Guard<A> {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if self.watch.fault().is_some() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            ctx.request_repaint();
            return;
        }
        self.app.logic(ctx, frame);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        if self.watch.fault().is_none() {
            self.app.ui(ui, frame);
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.app.save(storage);
    }

    fn on_exit(&mut self) {
        self.app.on_exit();
    }

    fn auto_save_interval(&self) -> std::time::Duration {
        self.app.auto_save_interval()
    }

    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        self.app.clear_color(visuals)
    }

    fn persist_egui_memory(&self) -> bool {
        self.app.persist_egui_memory()
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        self.app.raw_input_hook(ctx, input);
    }
}

thread_local! {
    static GPU_PANIC: Cell<bool> = const { Cell::new(false) };
}

fn is_gpu_source(file: &str) -> bool {
    file.split(['/', '\\']).any(|part| part.starts_with("wgpu") || part.starts_with("egui-wgpu"))
}

fn watch_panics() {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if info.location().is_some_and(|l| is_gpu_source(l.file())) {
                GPU_PANIC.with(|p| p.set(true));
            }
            previous(info);
        }));
    });
}

fn message(payload: &(dyn Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "panic".into())
}

fn from_panic(text: String) -> Fault {
    if text.contains("Out of Memory") || text.contains("not enough memory") {
        Fault::OutOfMemory(text)
    } else if text.contains("device is lost") {
        Fault::DeviceLost(text)
    } else {
        Fault::Other(text)
    }
}

pub fn run(
    open: impl FnMut(Attempt) -> eframe::Result,
    recovering: impl FnMut(&Fault, Rung, Restart),
) -> Result<(), Error> {
    let spec = std::env::var(INJECT_ENV).unwrap_or_default();
    let first = restart_rung().unwrap_or(0);
    climb(&spec, first, SETTLED, open, recovering, relaunch)
}

fn climb(
    inject: &str,
    first: usize,
    settled: Duration,
    mut open: impl FnMut(Attempt) -> eframe::Result,
    mut recovering: impl FnMut(&Fault, Rung, Restart),
    mut relaunch: impl FnMut(usize) -> std::io::Result<()>,
) -> Result<(), Error> {
    watch_panics();
    let mut last: Option<Fault> = None;
    let mut index = first;
    while let Some(&rung) = LADDER.get(index) {
        if let Some(fault) = &last {
            log::warn!("rebuilding the window on the {rung:?} rung after: {fault}");
            recovering(fault, rung, Restart::Window);
        }
        let watch = Watch::default();
        let attempt = Attempt { rung, watch: watch.clone(), inject: injection(inject, index) };
        GPU_PANIC.with(|p| p.set(false));
        let started = Instant::now();
        let result = catch_unwind(AssertUnwindSafe(|| open(attempt)));
        let next = if started.elapsed() >= settled { 1 } else { index + 1 };
        let fault = match (result, watch.fault()) {
            (Err(payload), held) => {
                if held.is_none() && !GPU_PANIC.with(Cell::get) {
                    resume_unwind(payload);
                }
                let fault = held.unwrap_or_else(|| from_panic(message(payload.as_ref())));
                if let Some(rung) = LADDER.get(next) {
                    log::warn!("restarting on the {rung:?} rung after: {fault}");
                    recovering(&fault, *rung, Restart::Process);
                    match relaunch(next) {
                        Ok(()) => return Ok(()),
                        Err(e) => log::error!("the restart failed: {e}"),
                    }
                }
                return Err(Error::GaveUp(fault));
            }
            (Ok(_), Some(fault)) => fault,
            (Ok(Err(eframe::Error::Wgpu(e))), None) => from_panic(e.to_string()),
            (Ok(Err(e)), None) => return Err(Error::Eframe(e)),
            (Ok(Ok(())), None) => return Ok(()),
        };
        last = Some(fault);
        index = next;
    }
    let fault = last.unwrap_or_else(|| Fault::Other("no attempt ran".into()));
    log::error!("giving up on the window: {fault}");
    Err(Error::GaveUp(fault))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default_wgpu_panic() -> ! {
        std::panic::panic_any("wgpu error: Out of Memory")
    }

    #[test]
    fn an_injected_out_of_memory_rebuilds_then_falls_back_to_software() {
        let (mut seen, mut told) = (Vec::new(), Vec::new());
        let done = windows(
            |attempt| {
                seen.push(attempt.rung);
                if attempt.rung != Rung::Software {
                    attempt.watch.report(Fault::OutOfMemory("injected".into()));
                }
                Ok(())
            },
            |fault, rung| told.push((fault.clone(), rung)),
        );
        assert!(done.is_ok());
        assert_eq!(seen, LADDER);
        assert_eq!(told.len(), 2);
        assert_eq!(told[0].1, Rung::Rebuilt);
    }

    #[test]
    fn a_full_gpu_on_every_rung_is_an_error_not_a_panic() {
        let done = windows(
            |attempt| {
                attempt.watch.report(Fault::OutOfMemory("injected".into()));
                Ok(())
            },
            |_, _| {},
        );
        assert!(matches!(done, Err(Error::GaveUp(Fault::OutOfMemory(_)))));
    }

    fn windows(
        open: impl FnMut(Attempt) -> eframe::Result,
        mut told: impl FnMut(&Fault, Rung),
    ) -> Result<(), Error> {
        climb(
            "",
            0,
            Duration::MAX,
            open,
            |fault, rung, _| told(fault, rung),
            |_| panic!("no new process was expected"),
        )
    }

    #[test]
    fn a_panic_restarts_the_process_because_the_event_loop_is_dead() {
        let (mut opened, mut restarted) = (0, Vec::new());
        let done = climb(
            "",
            0,
            Duration::MAX,
            |attempt| {
                opened += 1;
                attempt.watch.report(Fault::DeviceLost("injected".into()));
                default_wgpu_panic();
            },
            |_, _, how| assert_eq!(how, Restart::Process),
            |index| {
                restarted.push(index);
                Ok(())
            },
        );
        assert!(done.is_ok());
        assert_eq!((opened, restarted), (1, vec![1]));
    }

    #[cfg(unix)]
    #[test]
    fn a_child_process_does_not_inherit_the_restart() {
        assert_eq!(marked_rung(&marker(7, 2), 7), Some(2));
        assert_eq!(marked_rung(&marker(7, 2), 8), None);
    }

    #[test]
    fn faults_far_apart_never_use_up_the_ladder() {
        let mut seen = Vec::new();
        let done = climb(
            "",
            0,
            Duration::ZERO,
            |attempt| {
                seen.push(attempt.rung);
                if seen.len() < 6 {
                    attempt.watch.report(Fault::DeviceLost("injected".into()));
                }
                Ok(())
            },
            |_, _, _| {},
            |_| panic!("no new process was expected"),
        );
        assert!(done.is_ok());
        assert_eq!(seen.len(), 6);
        assert!(seen[1..].iter().all(|r| *r == Rung::Rebuilt), "{seen:?}");
    }

    #[test]
    fn a_panic_on_the_last_rung_gives_up() {
        let done = climb(
            "",
            2,
            Duration::MAX,
            |attempt| {
                attempt.watch.report(Fault::DeviceLost("injected".into()));
                default_wgpu_panic();
            },
            |_, _, _| {},
            |_| panic!("no new process was expected"),
        );
        assert!(matches!(done, Err(Error::GaveUp(_))));
    }

    #[test]
    fn a_panic_that_is_not_the_gpu_still_panics() {
        let caught = catch_unwind(|| windows(|_| panic!("a bug"), |_, _| {}));
        assert_eq!(message(caught.unwrap_err().as_ref()), "a bug");
    }

    #[test]
    fn only_graphics_crates_count_as_gpu_panics() {
        assert!(is_gpu_source("/r/wgpu-30.0.2/src/backend/wgpu_core.rs"));
        assert!(is_gpu_source(r"C:\r\egui-wgpu-0.37.0\src\renderer.rs"));
        assert!(!is_gpu_source("/r/egui-0.37.0/src/context.rs"));
        assert!(!is_gpu_source("src/gpu.rs"));
    }

    fn headless_device() -> wgpu::Device {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default()))
            .expect("a wgpu adapter");
        pollster::block_on(adapter.request_device(&Default::default())).expect("a device").0
    }

    #[test]
    fn the_default_wgpu_out_of_memory_panic_is_recovered() {
        let mut restarted = Vec::new();
        let done = climb(
            "",
            0,
            Duration::MAX,
            |_| {
                let _texture = exhaust(&headless_device());
                Ok(())
            },
            |fault, _, _| assert!(matches!(fault, Fault::OutOfMemory(_)), "{fault}"),
            |index| {
                restarted.push(index);
                Ok(())
            },
        );
        assert!(done.is_ok());
        assert_eq!(restarted, [1]);
    }

    #[test]
    fn a_real_wgpu_out_of_memory_is_caught_by_the_watch() {
        let device = headless_device();
        let watch = Watch::default();
        watch.attach(&device, &egui::Context::default());
        let _texture = exhaust(&device);
        assert!(matches!(watch.fault(), Some(Fault::OutOfMemory(_))), "{:?}", watch.fault());
    }
}

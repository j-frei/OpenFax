use crate::{local, native_options, Desktop};
use eframe::{egui, egui_wgpu, wgpu};
use std::cell::Cell;
use std::io::Write;
use std::path::PathBuf;
use std::rc::Rc;
use std::{env, fs};

const RENDERER_OVERRIDE: &str = "OPENFAX_WINDOWS_RENDERER";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Renderer {
    Direct3d,
    Software,
    OpenGl,
}

impl Renderer {
    fn name(self) -> &'static str {
        match self {
            Self::Direct3d => "Direct3D 12 (hardware)",
            Self::Software => "Direct3D 12 (software)",
            Self::OpenGl => "OpenGL",
        }
    }

    fn configure(self, options: &mut eframe::NativeOptions) {
        if self == Self::OpenGl {
            options.renderer = eframe::Renderer::Glow;
            return;
        }
        options.renderer = eframe::Renderer::Wgpu;
        let mut setup = egui_wgpu::WgpuSetupCreateNew::default();
        setup.instance_descriptor.backends = wgpu::Backends::DX12;
        // Use the Windows shader compiler so the executable needs no bundled DLLs.
        setup
            .instance_descriptor
            .backend_options
            .dx12
            .shader_compiler = wgpu::Dx12Compiler::Fxc;
        setup.native_adapter_selector = Some(std::sync::Arc::new(move |adapters, surface| {
            adapters
                .iter()
                .find(|adapter| {
                    (adapter.get_info().device_type == wgpu::DeviceType::Cpu)
                        == (self == Self::Software)
                        && surface.is_none_or(|surface| adapter.is_surface_supported(surface))
                })
                .cloned()
                .ok_or_else(|| format!("No compatible {} adapter", self.name()))
        }));
        options.wgpu_options.wgpu_setup = egui_wgpu::WgpuSetup::CreateNew(setup);
    }
}

const AUTOMATIC: &[Renderer] = &[Renderer::Direct3d, Renderer::Software, Renderer::OpenGl];

fn renderer_order(value: Option<&str>) -> (&'static [Renderer], bool) {
    match value.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        Some("dx12") => (&[Renderer::Direct3d], true),
        Some("software") => (&[Renderer::Software], true),
        Some("opengl") => (&[Renderer::OpenGl], true),
        None | Some("" | "auto") => (AUTOMATIC, true),
        Some(_) => (AUTOMATIC, false),
    }
}

pub(crate) fn run(restarted: bool) -> eframe::Result {
    let smoke_test = env::args_os().any(|arg| arg == "--startup-smoke-test");
    let requested = env::var(RENDERER_OVERRIDE).ok();
    let (renderers, valid) = renderer_order(requested.as_deref());
    let diagnostics = StartupLog::new();
    if !valid {
        diagnostics.record(format_args!(
            "Unrecognized {RENDERER_OVERRIDE}. Using auto."
        ));
    }
    let mut failures = Vec::new();
    for &renderer in renderers {
        diagnostics.record(format_args!("Trying {}", renderer.name()));
        let mut options = native_options();
        renderer.configure(&mut options);
        let started = Rc::new(Cell::new(false));
        let app_started = Rc::clone(&started);
        let app_log = diagnostics.clone();
        let result = eframe::run_native(
            "OpenFax Desktop",
            options,
            Box::new(move |creation| {
                let mut app = if smoke_test {
                    Desktop::with_settings(&creation.egui_ctx, local::Settings::default(), None)
                } else {
                    Desktop::new(&creation.egui_ctx, restarted)
                };
                app.startup_smoke_test = smoke_test;
                app_started.set(true);
                if let Some(state) = &creation.wgpu_render_state {
                    app_log.record(format_args!(
                        "Window initialized with {} on {}",
                        renderer.name(),
                        state.adapter.get_info().name,
                    ));
                } else {
                    app_log.record(format_args!("Window initialized with {}", renderer.name()));
                }
                Ok(Box::new(app))
            }),
        );
        match result {
            Ok(()) => return Ok(()),
            Err(error) => {
                diagnostics.record(format_args!("{}: {error}", renderer.name()));
                let retry = !started.get()
                    && matches!(
                        error,
                        eframe::Error::Wgpu(_)
                            | eframe::Error::Glutin(_)
                            | eframe::Error::NoGlutinConfigs(..)
                            | eframe::Error::OpenGL(_)
                    );
                failures.push(error);
                if !retry {
                    break;
                }
            }
        }
    }
    if !smoke_test {
        diagnostics.show_error(&failures);
    }
    Err(failures.pop().expect("at least one renderer failed"))
}

#[derive(Clone)]
struct StartupLog(Option<PathBuf>);

impl StartupLog {
    fn new() -> Self {
        let path = env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .map(|path| path.join("openfax").join("startup.log"))
            .filter(|path| {
                let reset = || {
                    fs::create_dir_all(path.parent().expect("startup log parent"))?;
                    let mut file = fs::File::create(path)?;
                    writeln!(file, "OpenFax Desktop {}", env!("CARGO_PKG_VERSION"))
                };
                reset().is_ok()
            });
        Self(path)
    }

    fn record(&self, message: std::fmt::Arguments<'_>) {
        if let Some(path) = &self.0 {
            if let Ok(mut file) = fs::OpenOptions::new().append(true).open(path) {
                let _ = writeln!(file, "{message}");
            }
        }
    }

    fn show_error(&self, failures: &[eframe::Error]) {
        let mut message = failures
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n\n");
        if let Some(path) = &self.0 {
            message.push_str(&format!("\n\nStartup log: {}", path.display()));
        }
        rfd::MessageDialog::new()
            .set_title("OpenFax Desktop")
            .set_level(rfd::MessageLevel::Error)
            .set_description(message)
            .show();
    }
}

pub(crate) fn keep_cursor_visible(ctx: &egui::Context) {
    // The Windows I-beam can blend into our light text fields. Use the system
    // arrow over text while preserving selection and the insertion caret.
    ctx.output_mut(|output| {
        if matches!(
            output.cursor_icon,
            egui::CursorIcon::None | egui::CursorIcon::Text | egui::CursorIcon::VerticalText
        ) {
            output.cursor_icon = egui::CursorIcon::Default;
        }
    });
    let restore = ctx.input(|input| {
        input.focused
            && input.pointer.has_pointer()
            && input.events.iter().any(|event| {
                matches!(
                    event,
                    egui::Event::PointerMoved(_) | egui::Event::WindowFocused(true)
                )
            })
    });
    if restore {
        ctx.send_viewport_cmd(egui::ViewportCommand::CursorVisible(true));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renderers_fall_back_to_software_and_opengl_and_allow_explicit_overrides() {
        assert_eq!(renderer_order(None), (AUTOMATIC, true));
        assert_eq!(renderer_order(Some("wrong")), (AUTOMATIC, false));
        for (value, renderer) in [
            ("dx12", Renderer::Direct3d),
            (" Software ", Renderer::Software),
            ("opengl", Renderer::OpenGl),
        ] {
            assert_eq!(renderer_order(Some(value)), ([renderer].as_slice(), true));
        }
    }

    #[test]
    fn visibility_guard_uses_the_arrow_over_text_and_preserves_other_shapes() {
        let ctx = egui::Context::default();
        for (requested, expected) in [
            (egui::CursorIcon::None, egui::CursorIcon::Default),
            (egui::CursorIcon::Text, egui::CursorIcon::Default),
            (egui::CursorIcon::VerticalText, egui::CursorIcon::Default),
            (
                egui::CursorIcon::PointingHand,
                egui::CursorIcon::PointingHand,
            ),
            (
                egui::CursorIcon::ResizeHorizontal,
                egui::CursorIcon::ResizeHorizontal,
            ),
        ] {
            let mut input = egui::RawInput::default();
            input
                .events
                .push(egui::Event::PointerMoved(egui::pos2(1.0, 1.0)));
            let output = ctx.run(input, |ctx| {
                ctx.set_cursor_icon(requested);
                keep_cursor_visible(ctx);
            });
            assert_eq!(output.platform_output.cursor_icon, expected);
            assert!(output.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .contains(&egui::ViewportCommand::CursorVisible(true)));
        }
    }
}

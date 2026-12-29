//! Opens a window, or draws a picture without one.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Result, bail};
use beamspeak_native::Engine;
use beamspeak_native::cli::ClientArgs;
use beamspeak_tower::{CHANNEL, HEARING};
use bevy::app::ScheduleRunnerPlugin;
use bevy::camera::RenderTarget;
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use bevy::render::view::screenshot::{Screenshot, ScreenshotCaptured, save_to_disk};
use bevy::window::ExitCondition;
use bevy::winit::WinitPlugin;
use clap::Parser;

use crate::camera::Zoom;
use crate::screens::Viewing;
use crate::world::Start;

/// BeamSpeak in 3D: a tower of servers
#[derive(Parser)]
#[command(version)]
struct Args {
    /// The server that is home to the tower.
    #[command(flatten)]
    client: ClientArgs,

    /// Join voice immediately.
    #[arg(long)]
    voice: bool,

    /// Watch whatever people nearby share, without being asked.
    #[arg(long)]
    watch: bool,

    /// Save a picture to this PNG file after a few seconds, without opening
    /// a window, and exit.
    #[arg(long, value_name = "FILE")]
    screenshot: Option<PathBuf>,

    /// Where to stand at first: a position as `X,Y,Z`.
    #[arg(long, value_parser = parse_position, allow_hyphen_values = true)]
    at: Option<Vec3>,

    /// Distance of the camera, in meters.
    #[arg(long, value_name = "METERS")]
    zoom: Option<f32>,
}

fn parse_position(text: &str) -> Result<Vec3> {
    let numbers: Vec<f32> = text.split(',').map(str::parse).collect::<Result<_, _>>()?;
    match numbers[..] {
        [x, y, z] => Ok(Vec3::new(x, y, z)),
        _ => bail!("expected X,Y,Z"),
    }
}

pub fn run() -> Result<()> {
    let args = Args::parse();
    let identity = args.client.load_identity()?;
    if args.client.alias.is_some() {
        args.client.save_alias(&args.client.load_alias())?;
    }
    let mut engine = Engine::start(args.client.config(identity, Some(HEARING)))?;
    engine.update(move |client| {
        client.join(CHANNEL);
        client.set_voice(args.voice);
    });

    let mut app = App::new();
    match args.screenshot {
        Some(path) => draw_to(&mut app, path),
        None => {
            let window = Window {
                title: "BeamSpeak".into(),
                name: Some("beamspeak".into()),
                ..default()
            };
            app.add_plugins(DefaultPlugins.set(WindowPlugin {
                primary_window: Some(window),
                ..default()
            }));
            app.world_mut().spawn(Camera3d::default());
            crate::notices::start(&mut app, &mut engine);
        }
    }
    if let Some(at) = args.at {
        app.insert_resource(Start(at));
    }
    if let Some(distance) = args.zoom {
        app.insert_resource(Zoom(distance));
    }
    app.insert_resource(Viewing::new(args.watch));
    crate::add_client(&mut app, engine, true);
    match app.run() {
        AppExit::Success => Ok(()),
        AppExit::Error(code) => bail!("exited with {code}"),
    }
}

/// Only the browser has another client at hand.
pub const HAS_TEXT_CLIENT: bool = false;
pub fn open_text_client(_is_invited: bool) {}

/// Time to compile shaders, connect, and hear from everyone.
const DELAY: Duration = Duration::from_secs(9);

#[derive(Resource)]
struct Picture {
    path: PathBuf,
    timer: Timer,
    image: Handle<Image>,
}

fn draw_to(app: &mut App, path: PathBuf) {
    let no_window = WindowPlugin {
        primary_window: None,
        exit_condition: ExitCondition::DontExit,
        ..default()
    };
    app.add_plugins((
        DefaultPlugins.set(no_window).disable::<WinitPlugin>(),
        ScheduleRunnerPlugin::run_loop(Duration::from_millis(16)),
    ));
    let image = Image::new_target_texture(1440, 810, TextureFormat::Rgba8UnormSrgb, None);
    let image = app.world_mut().resource_mut::<Assets<Image>>().add(image);
    app.world_mut().spawn((
        Camera3d::default(),
        IsDefaultUiCamera,
        RenderTarget::Image(image.clone().into()),
    ));
    app.insert_resource(Picture {
        path,
        timer: Timer::new(DELAY, TimerMode::Once),
        image,
    })
    .add_systems(Update, capture);
}

fn capture(mut commands: Commands, time: Res<Time>, mut picture: ResMut<Picture>) {
    if picture.timer.tick(time.delta()).just_finished() {
        commands
            .spawn(Screenshot::image(picture.image.clone()))
            .observe(save_to_disk(picture.path.clone()))
            .observe(
                |_: On<ScreenshotCaptured>, mut exit: MessageWriter<AppExit>| {
                    exit.write(AppExit::Success);
                },
            );
    }
}

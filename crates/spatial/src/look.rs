//! Colors, materials and shapes that everything is made of.

use beamspeak_core::name_hue;
use bevy::asset::embedded_asset;
use bevy::light::GlobalAmbientLight;
use bevy::pbr::{ExtendedMaterial, MaterialExtension};
use bevy::prelude::*;
use bevy::render::render_resource::{AsBindGroup, ShaderType};
use bevy::shader::ShaderRef;

pub const TEXT: Color = Color::srgb(0.945, 0.953, 0.969);
pub const MUTED: Color = Color::srgb(0.584, 0.600, 0.635);
/// Where the user is, and the main thing to do.
pub const YOU: Color = Color::srgb(0.980, 0.961, 0.922);
/// What the program reports, such as who is talking.
pub const SYSTEM: Color = Color::srgb(0.702, 0.780, 0.902);
pub const FAILED: Color = Color::srgb(1.0, 0.478, 0.412);
pub const PANEL: Color = Color::srgba(0.035, 0.035, 0.043, 0.92);
pub const RAISED: Color = Color::srgb(0.160, 0.163, 0.175);
/// What things are made of, from the ground up.
pub const NIGHT: Color = Color::BLACK;
pub const PLATE: Color = Color::srgb(0.067, 0.067, 0.078);
pub const LINE: Color = Color::srgb(0.30, 0.31, 0.34);

pub fn plugin(app: &mut App) {
    embedded_asset!(app, "dots.wesl");
    app.add_plugins(MaterialPlugin::<Paint>::default())
        .insert_resource(ClearColor(NIGHT))
        .insert_resource(GlobalAmbientLight {
            color: Color::WHITE,
            brightness: 900.0,
            ..default()
        })
        .init_resource::<Shapes>()
        .init_resource::<Fonts>();
}

/// Meshes one meter in size, to be scaled.
#[derive(Resource)]
pub struct Shapes {
    pub block: Handle<Mesh>,
    /// Upright.
    pub cylinder: Handle<Mesh>,
    pub ball: Handle<Mesh>,
}

impl FromWorld for Shapes {
    fn from_world(world: &mut World) -> Self {
        let mut meshes = world.resource_mut::<Assets<Mesh>>();
        Self {
            block: meshes.add(Cuboid::from_length(1.0)),
            cylinder: meshes.add(Cylinder::new(0.5, 1.0).mesh().resolution(40)),
            ball: meshes.add(Sphere::new(0.5).mesh().uv(24, 16)),
        }
    }
}

#[derive(Resource)]
pub struct Fonts {
    pub regular: Handle<Font>,
    pub bold: Handle<Font>,
    /// Letters made of dots, for signs.
    pub dots: Handle<Font>,
}

impl FromWorld for Fonts {
    fn from_world(world: &mut World) -> Self {
        let mut fonts = world.resource_mut::<Assets<Font>>();
        let mut add = |bytes: &[u8]| fonts.add(Font::from_bytes(bytes.to_vec()));
        Self {
            regular: add(include_bytes!("../../desktop/fonts/NotoSans-Regular.ttf")),
            bold: add(include_bytes!("../../desktop/fonts/NotoSans-Medium.ttf")),
            dots: add(include_bytes!("../fonts/Dots.ttf")),
        }
    }
}

impl Fonts {
    pub fn regular(&self, size: f32) -> TextFont {
        TextFont::from(self.regular.clone()).with_font_size(size)
    }

    /// The dots only have letters of ASCII.
    pub fn sign(&self, text: &str) -> TextFont {
        let font = if text.is_ascii() {
            &self.dots
        } else {
            &self.bold
        };
        TextFont::from(font.clone())
    }

    pub fn bold(&self, size: f32) -> TextFont {
        TextFont::from(self.bold.clone()).with_font_size(size)
    }
}

/// One of the [`Shapes`], stretched to `size`.
pub fn part(
    mesh: &Handle<Mesh>,
    size: [f32; 3],
    at: [f32; 3],
    paint: &Handle<Paint>,
) -> impl Bundle + use<> {
    (
        Mesh3d(mesh.clone()),
        MeshMaterial3d(paint.clone()),
        Transform::from_translation(at.into()).with_scale(size.into()),
    )
}

/// Someone's color, as in the other clients.
pub fn name_color(name: &str) -> Color {
    Color::hsl(name_hue(name) * 360.0, 0.5, 0.75)
}

/// The color of a server, which depends only on its name.
pub fn site_hue(name: &str) -> f32 {
    let mixed = name.bytes().fold(7_u32, |sum, byte| {
        sum.wrapping_mul(31).wrapping_add(byte.into())
    });
    // Steps by the golden angle, which keeps neighbors apart.
    (mixed % 360) as f32 * 137.5 % 360.0
}

/// What everything in the world is painted with.
pub type Paint = ExtendedMaterial<StandardMaterial, Dots>;

/// Puts dots on things, and lights their edges. Most have neither. See `dots.wesl`.
#[derive(Asset, AsBindGroup, TypePath, Debug, Clone, Default)]
pub struct Dots {
    #[uniform(100)]
    look: DotLook,
}

#[derive(ShaderType, Debug, Clone, Default)]
struct DotLook {
    color: Vec4,
    pitch: f32,
    radius: f32,
    lit: f32,
    rim: Vec4,
}

impl MaterialExtension for Dots {
    fn fragment_shader() -> ShaderRef {
        "embedded://beamspeak_spatial/dots.wesl".into()
    }
}

/// What can be added to a [`Paint`].
pub trait Dotted: Sized {
    /// `pitch` is in meters, and `glow` is how much they need no light.
    fn dots(self, color: Color, pitch: f32, glow: f32) -> Self;
    /// Leaves only this part of the dots, at random.
    fn sparse(self, lit: f32) -> Self;
    fn rim(self, color: Color, strength: f32) -> Self;
}

impl Dotted for Paint {
    fn dots(mut self, color: Color, pitch: f32, glow: f32) -> Self {
        let look = &mut self.extension.look;
        look.color = color.to_linear().to_vec3().extend(glow);
        (look.pitch, look.radius, look.lit) = (pitch, 0.13, 1.0);
        self
    }

    fn sparse(mut self, lit: f32) -> Self {
        self.extension.look.lit = lit;
        self.extension.look.radius = 0.3;
        self
    }

    fn rim(mut self, color: Color, strength: f32) -> Self {
        self.extension.look.rim = color.to_linear().to_vec3().extend(strength);
        self
    }
}

fn paint(base: StandardMaterial) -> Paint {
    let extension = Dots::default();
    Paint { base, extension }
}

pub fn matte(color: Color) -> Paint {
    paint(StandardMaterial {
        base_color: color,
        perceptual_roughness: 0.9,
        reflectance: 0.0,
        ..default()
    })
}

pub fn glowing(color: Color, strength: f32) -> Paint {
    paint(StandardMaterial {
        base_color: color,
        emissive: color.to_linear() * strength,
        ..default()
    })
}

pub fn glass(color: Color) -> Paint {
    paint(StandardMaterial {
        base_color: color,
        alpha_mode: AlphaMode::Blend,
        // Without glare.
        perceptual_roughness: 1.0,
        reflectance: 0.0,
        ..default()
    })
}

//! Colors, materials and shapes that everything is made of.

use beamspeak_core::name_hue;
use bevy::light::GlobalAmbientLight;
use bevy::prelude::*;

pub const TEXT: Color = Color::srgb(0.894, 0.902, 0.922);
pub const MUTED: Color = Color::srgb(0.565, 0.592, 0.647);
pub const AMBER: Color = Color::srgb(0.941, 0.706, 0.298);
pub const GREEN: Color = Color::srgb(0.310, 0.816, 0.541);
pub const RED: Color = Color::srgb(0.937, 0.447, 0.447);
pub const PANEL: Color = Color::srgba(0.078, 0.086, 0.106, 0.88);
pub const RAISED: Color = Color::srgb(0.149, 0.169, 0.208);
const NIGHT: Color = Color::srgb(0.035, 0.045, 0.075);

pub fn plugin(app: &mut App) {
    app.insert_resource(ClearColor(NIGHT))
        .insert_resource(GlobalAmbientLight {
            color: Color::srgb(0.75, 0.82, 1.0),
            brightness: 330.0,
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
}

impl FromWorld for Fonts {
    fn from_world(world: &mut World) -> Self {
        let mut fonts = world.resource_mut::<Assets<Font>>();
        let mut add = |bytes: &[u8]| fonts.add(Font::from_bytes(bytes.to_vec()));
        Self {
            regular: add(include_bytes!(
                "../../desktop/fonts/IBMPlexSans-Regular.ttf"
            )),
            bold: add(include_bytes!(
                "../../desktop/fonts/IBMPlexSans-SemiBold.ttf"
            )),
        }
    }
}

impl Fonts {
    pub fn regular(&self, size: f32) -> TextFont {
        TextFont::from(self.regular.clone()).with_font_size(size)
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
    paint: &Handle<StandardMaterial>,
) -> impl Bundle + use<> {
    (
        Mesh3d(mesh.clone()),
        MeshMaterial3d(paint.clone()),
        Transform::from_translation(at.into()).with_scale(size.into()),
    )
}

/// Someone's color, as in the other clients.
pub fn name_color(name: &str) -> Color {
    Color::hsl(name_hue(name) * 360.0, 0.55, 0.72)
}

/// The color of a server, which depends only on its name.
pub fn site_hue(name: &str) -> f32 {
    let mixed = name.bytes().fold(7_u32, |sum, byte| {
        sum.wrapping_mul(31).wrapping_add(byte.into())
    });
    // Steps by the golden angle, which keeps neighbors apart.
    (mixed % 360) as f32 * 137.5 % 360.0
}

pub fn matte(color: Color) -> StandardMaterial {
    StandardMaterial {
        base_color: color,
        perceptual_roughness: 0.9,
        reflectance: 0.2,
        ..default()
    }
}

pub fn glowing(color: Color, strength: f32) -> StandardMaterial {
    StandardMaterial {
        base_color: color,
        emissive: color.to_linear() * strength,
        ..default()
    }
}

pub fn glass(color: Color) -> StandardMaterial {
    StandardMaterial {
        base_color: color,
        alpha_mode: AlphaMode::Blend,
        perceptual_roughness: 0.1,
        ..default()
    }
}

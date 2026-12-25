//! Dots that stand for people and show that something is going on.

use beamspeak_core::{NAME_DOTS, glint, name_dots, voice_level};
use gpui_kit::prelude::*;
use gpui_kit::{Bounds, Hsla, Pixels, Point, Window, canvas, fill, point, px, size};

use crate::theme::{name_color, system};

/// How large dots are, as parts of the space between them.
const LIT: f32 = 0.4;
const UNLIT: f32 = 0.14;

/// The pattern that goes with a name.
pub fn face(name: &str, side: Pixels) -> impl IntoElement + use<> {
    let (dots, color) = (name_dots(name), name_color(name));
    draw(
        NAME_DOTS,
        NAME_DOTS,
        side / NAME_DOTS as f32,
        move |row, column| match dots[row][column] {
            true => (LIT, color),
            false => (UNLIT, color.opacity(0.35)),
        },
    )
}

/// Something is under way.
pub fn activity(count: usize, seconds: f32) -> impl IntoElement + use<> {
    draw(1, count, px(6.), move |_, column| {
        let at = column as f32 / (count - 1) as f32;
        (LIT, system().opacity(glint(at, seconds)))
    })
}

/// Someone is talking.
pub fn levels(seconds: f32) -> impl IntoElement + use<> {
    const ROWS: usize = 4;
    draw(ROWS, 5, px(4.), move |row, column| {
        let height = voice_level(column, seconds) * ROWS as f32;
        let lit = (ROWS - row) as f32 <= height.ceil();
        (LIT, system().opacity(if lit { 1. } else { 0.18 }))
    })
}

fn draw(
    rows: usize,
    columns: usize,
    pitch: Pixels,
    look: impl Fn(usize, usize) -> (f32, Hsla) + 'static,
) -> impl IntoElement {
    let paint = move |bounds: Bounds<Pixels>, (), window: &mut Window, _: &mut _| {
        for row in 0..rows {
            for column in 0..columns {
                let (radius, color) = look(row, column);
                let middle = point(pitch * (column as f32 + 0.5), pitch * (row as f32 + 0.5));
                dot(bounds.origin + middle, pitch * radius, color, window);
            }
        }
    };
    canvas(|_, _, _| (), paint)
        .flex_none()
        .w(pitch * columns as f32)
        .h(pitch * rows as f32)
}

fn dot(middle: Point<Pixels>, radius: Pixels, color: Hsla, window: &mut Window) {
    let corner = middle - point(radius, radius);
    let bounds = Bounds::new(corner, size(radius * 2., radius * 2.));
    window.paint_quad(fill(bounds, color).corner_radii(radius));
}

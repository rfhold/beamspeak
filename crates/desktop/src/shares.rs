//! Screens, windows and cameras that people in voice show each other.

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::Arc;

use beamspeak_core::{Share, ShareKind, ShareSize, State};
use beamspeak_native::{Image, Pictures};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Icon, Sizable, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Div, ElementId, FocusHandle, KeyDownEvent, ObjectFit, Pixels, RenderImage,
    Stateful, Task, TestSupportExt, Window, black, div, px, relative,
};
use image::{Frame, RgbaImage};
use tokio::sync::watch;

use crate::Command;
use crate::app::BeamSpeak;
use crate::assets::Glyph;
use crate::files::painted;
use crate::theme::bright;

/// The pictures of small ones and the user's own.
const SMALL: (f32, f32) = (224., 126.);

pub(crate) struct Shares {
    pictures: watch::Receiver<Pictures>,
    others: HashMap<u32, Shown>,
    own: HashMap<usize, Shown>,
    /// Fills the window.
    filled: Option<u32>,
    focus: FocusHandle,
    /// Why nothing is shared.
    problem: Option<String>,
    following: Option<Task<()>>,
}

struct Shown {
    source: Arc<Image>,
    image: Arc<RenderImage>,
}

impl Shares {
    pub fn new(cx: &App) -> Self {
        Self {
            pictures: watch::channel(Pictures::default()).1,
            others: HashMap::new(),
            own: HashMap::new(),
            filled: None,
            focus: cx.focus_handle(),
            problem: None,
            following: None,
        }
    }
}

/// Has `shown` hold these and nothing else, and frees the others.
fn replace<K: Copy + Eq + Hash>(
    shown: &mut HashMap<K, Shown>,
    pictures: impl Iterator<Item = (K, Arc<Image>)>,
    cx: &mut App,
) {
    let mut old = std::mem::take(shown);
    for (key, source) in pictures {
        let kept = old.remove(&key);
        if let Some(kept) = kept {
            if Arc::ptr_eq(&kept.source, &source) {
                shown.insert(key, kept);
                continue;
            }
            cx.drop_image(kept.image, None);
        }
        let (width, height) = (source.width as u32, source.height as u32);
        // GPUI has the same order of colors, whatever the type is called.
        if let Some(pixels) = RgbaImage::from_raw(width, height, source.pixels.clone()) {
            let image = Arc::new(RenderImage::new(vec![Frame::new(pixels)]));
            shown.insert(key, Shown { source, image });
        }
    }
    for gone in old.into_values() {
        cx.drop_image(gone.image, None);
    }
}

fn glyph(kind: ShareKind) -> Glyph {
    match kind {
        ShareKind::Camera => Glyph::Camera,
        _ => Glyph::Screen,
    }
}

impl BeamSpeak {
    /// Shows what arrives here from now on.
    pub(crate) fn follow_pictures(
        &mut self,
        pictures: watch::Receiver<Pictures>,
        cx: &mut Context<Self>,
    ) {
        let mut news = pictures.clone();
        self.shares.pictures = pictures;
        self.shares.following = Some(cx.spawn(async move |this, cx| {
            // Fails once the connection is gone, and so are the pictures.
            while news.changed().await.is_ok() {
                if this.update(cx, |this, cx| this.show_pictures(cx)).is_err() {
                    return;
                }
            }
            let _ = this.update(cx, |this, cx| this.leave_shares(cx));
        }));
    }

    /// Without a window, none are kept.
    pub(crate) fn show_pictures(&mut self, cx: &mut Context<Self>) {
        let pictures = match self.window() {
            Some(_) => self.shares.pictures.borrow().clone(),
            None => Pictures::default(),
        };
        replace(&mut self.shares.others, pictures.others.into_iter(), cx);
        replace(&mut self.shares.own, pictures.own.into_iter(), cx);
        cx.notify();
    }

    pub(crate) fn leave_shares(&mut self, cx: &mut Context<Self>) {
        self.shares.pictures = watch::channel(Pictures::default()).1;
        self.shares.problem = None;
        self.shares.filled = None;
        self.show_pictures(cx);
    }

    pub(crate) fn share_failed(&mut self, why: String) {
        self.shares.problem = Some(why);
    }

    fn share(&mut self, command: Command, cx: &mut Context<Self>) {
        self.shares.problem = None;
        self.send(command);
        cx.notify();
    }

    /// Beside the other buttons for voice.
    pub(crate) fn share_buttons(&self, voice: &State, cx: &mut Context<Self>) -> Option<Div> {
        let button = |id, glyph, label, tooltip, command: Command| {
            Button::new(id)
                .flex_1()
                .icon(glyph)
                .label(label)
                .tooltip(tooltip)
                .on_click(cx.listener(move |this, _, _, cx| this.share(command.clone(), cx)))
        };
        voice.can_share.then(|| {
            h_flex()
                .gap_2()
                .child(button(
                    "share-screen",
                    Glyph::Screen,
                    "Screen",
                    "Share a screen or window",
                    Command::ShareScreen,
                ))
                .child(button(
                    "share-camera",
                    Glyph::Camera,
                    "Camera",
                    "Share your camera",
                    Command::ShareCamera,
                ))
        })
    }

    /// What people share where the user is in voice, whatever else is in view.
    pub(crate) fn shares(
        &self,
        voice: &State,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let height = window.viewport_size().height * 0.5;
        let theme = cx.theme();
        let problem = self.shares.problem.as_ref().map(|why| {
            div()
                .text_sm()
                .text_color(theme.danger)
                .child(format!("Nothing is shared. {why}"))
        });
        let border = theme.border;
        let (mut offers, mut large, mut small) = (Vec::new(), Vec::new(), Vec::new());
        for (share, _) in voice.shown().filter(|_| voice.in_voice) {
            match share.watching {
                None => offers.push(self.offer(voice, share, cx)),
                Some(ShareSize::Full) => large.push(self.large(voice, share, height, cx)),
                Some(ShareSize::Small) => small.push(self.small(voice, share, cx)),
            }
        }
        for share in voice.sharing().filter(|_| voice.in_voice) {
            small.push(self.own(voice, share, cx));
        }
        let is_empty = offers.is_empty() && large.is_empty() && small.is_empty();
        if is_empty && problem.is_none() {
            return None;
        }
        let small =
            (!small.is_empty()).then(|| h_flex().flex_wrap().items_start().gap_2().children(small));
        Some(
            v_flex()
                .id("shares")
                .flex_none()
                .max_h(relative(0.65))
                .overflow_y_scroll()
                .px_5()
                .py_2()
                .gap_2()
                .border_b_1()
                .border_color(border)
                .children(problem)
                .children(offers)
                .children(large)
                .children(small),
        )
    }

    fn offer(&self, voice: &State, share: &Share, cx: &mut Context<Self>) -> Div {
        let number = share.number;
        h_flex()
            .flex_none()
            .gap_3()
            .child(Icon::new(glyph(share.kind)).text_color(cx.theme().muted_foreground))
            .child(self.words(voice.share_title(share), "", cx))
            .child(
                Button::new(("watch", number as usize))
                    .primary()
                    .small()
                    .icon(Glyph::Play)
                    .label("Watch")
                    .on_click(cx.listener(move |this, _, _, _| {
                        this.send(Command::Watch(number, Some(ShareSize::Full)));
                    })),
            )
    }

    fn large(&self, voice: &State, share: &Share, height: Pixels, cx: &mut Context<Self>) -> Div {
        let number = share.number;
        let fill = Button::new(("fill", number as usize))
            .ghost()
            .small()
            .icon(Glyph::Maximize)
            .tooltip("Fill the window")
            .accessibility_label("Fill the window")
            .on_click(cx.listener(move |this, _, window, cx| this.fill(number, window, cx)));
        let image = self.shares.others.get(&number);
        let shape = image.map_or(16. / 9., |it| {
            it.source.width as f32 / it.source.height as f32
        });
        let picture = div()
            .id(("large", number as usize))
            .aspect_ratio(shape)
            .w_full()
            .max_h(height)
            .bg(black())
            .children(image.map(|it| painted(it.image.clone(), ObjectFit::Contain).size_full()))
            .on_click(cx.listener(move |this, _, window, cx| this.fill(number, window, cx)));
        let about = h_flex()
            .px_3()
            .py_1()
            .gap_2()
            .child(Icon::new(glyph(share.kind)).text_color(cx.theme().muted_foreground))
            .child(self.words(voice.share_title(share), waiting(image), cx))
            .child(fill)
            .child(self.leave(number, cx));
        framed(cx).child(picture.test_support()).child(about)
    }

    fn small(&self, voice: &State, share: &Share, cx: &mut Context<Self>) -> Div {
        let number = share.number;
        let image = self.shares.others.get(&number);
        let picture = small_picture(("small", number as usize), image)
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, _| {
                this.send(Command::Watch(number, Some(ShareSize::Full)));
            }));
        let words = self.words(voice.share_title(share), waiting(image), cx);
        self.small_card(picture, words, self.leave(number, cx), cx)
    }

    fn own(&self, voice: &State, share: &Share, cx: &mut Context<Self>) -> Div {
        let place = share.place.unwrap_or_default();
        let picture = small_picture(("own", place), self.shares.own.get(&place));
        let words = self.words(voice.share_title(share), voice.share_audience(share), cx);
        let stop = Button::new(("stop-share", place))
            .ghost()
            .small()
            .icon(Glyph::Close)
            .tooltip("Stop sharing")
            .accessibility_label("Stop sharing")
            .on_click(cx.listener(move |this, _, _, _| this.send(Command::StopShare(place))));
        self.small_card(picture, words, stop, cx)
    }

    fn small_card(&self, picture: Stateful<Div>, words: Div, button: Button, cx: &App) -> Div {
        let about = h_flex().pl_3().pr_1().py_1().gap_2();
        let about = about.child(words).child(button);
        framed(cx)
            .w(px(SMALL.0))
            .max_w_full()
            .child(picture.test_support())
            .child(about)
    }

    fn words(&self, title: String, note: impl Into<String>, cx: &App) -> Div {
        let note = Some(note.into()).filter(|it| !it.is_empty());
        let muted = cx.theme().muted_foreground;
        v_flex()
            .flex_1()
            .min_w_0()
            .text_sm()
            .child(div().truncate().text_color(bright()).child(title))
            .children(note.map(|it| div().truncate().text_xs().text_color(muted).child(it)))
    }

    fn leave(&self, number: u32, cx: &mut Context<Self>) -> Button {
        Button::new(("leave", number as usize))
            .ghost()
            .small()
            .icon(Glyph::Close)
            .tooltip("Stop watching")
            .accessibility_label("Stop watching")
            .on_click(cx.listener(move |this, _, _, _| this.send(Command::Watch(number, None))))
    }

    fn fill(&mut self, number: u32, window: &mut Window, cx: &mut Context<Self>) {
        self.shares.filled = Some(number);
        self.shares.focus.focus(window, cx);
        cx.notify();
    }

    fn unfill(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.shares.filled = None;
        self.inputs
            .message
            .update(cx, |message, cx| message.focus(window, cx));
        cx.notify();
    }

    /// The one that fills the window, for as long as the user watches it.
    pub(crate) fn filled(&self, voice: &State, cx: &mut Context<Self>) -> Option<Div> {
        let number = self.shares.filled?;
        let (share, _) = voice.shown().find(|(it, _)| it.number == number)?;
        share.watching?;
        let image = self.shares.others.get(&number);
        let about = h_flex()
            .flex_none()
            .px_5()
            .py_2()
            .gap_2()
            .bg(cx.theme().background)
            .child(self.words(voice.share_title(share), waiting(image), cx))
            .child(
                Button::new("unfill")
                    .ghost()
                    .small()
                    .icon(Glyph::Close)
                    .tooltip("Back")
                    .accessibility_label("Back")
                    .on_click(cx.listener(|this, _, window, cx| this.unfill(window, cx))),
            );
        let picture =
            div().id("filled").flex_1().min_h_0().w_full().children(
                image.map(|it| painted(it.image.clone(), ObjectFit::Contain).size_full()),
            );
        let close = cx.listener(|this, event: &KeyDownEvent, window, cx| {
            if event.keystroke.key == "escape" {
                this.unfill(window, cx);
            }
        });
        Some(
            v_flex()
                .track_focus(&self.shares.focus)
                .on_key_down(close)
                .absolute()
                .inset_0()
                .occlude()
                .bg(black())
                .child(picture.test_support())
                .child(about),
        )
    }
}

fn framed(cx: &App) -> Div {
    v_flex()
        .flex_none()
        .overflow_hidden()
        .rounded_lg()
        .border_1()
        .border_color(cx.theme().border)
}

fn waiting(image: Option<&Shown>) -> &'static str {
    match image {
        Some(_) => "",
        None => "Waiting for the picture",
    }
}

fn small_picture(id: impl Into<ElementId>, image: Option<&Shown>) -> Stateful<Div> {
    let image = image.map(|it| painted(it.image.clone(), ObjectFit::Contain).size_full());
    let room = div().id(id).w_full().h(px(SMALL.1)).bg(black());
    room.children(image)
}

//! Pictures as VP9 has them, and as screens and cameras give them.

/// One brightness for each pixel, and one color for every four.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Picture {
    pub width: usize,
    pub height: usize,
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
}

/// Of the bytes of a pixel. The fourth does not matter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    Rgba,
    Bgra,
}

impl Picture {
    pub fn resize(&mut self, width: usize, height: usize) {
        (self.width, self.height) = (width, height);
        self.y.resize(width * height, 0);
        let half = width.div_ceil(2) * height.div_ceil(2);
        self.u.resize(half, 128);
        self.v.resize(half, 128);
    }

    /// Takes over `pixels`, whose rows are `stride` bytes apart. An odd row or
    /// column at the end is left out.
    pub fn fill(
        &mut self,
        pixels: &[u8],
        stride: usize,
        width: usize,
        height: usize,
        order: Order,
    ) {
        assert!(width >= 2 && height >= 2 && stride >= width * 4);
        assert!(pixels.len() >= stride * (height - 1) + width * 4);
        let (width, height) = (width & !1, height & !1);
        self.resize(width, height);
        match order {
            Order::Rgba => self.convert::<0, 2>(pixels, stride),
            Order::Bgra => self.convert::<2, 0>(pixels, stride),
        }
    }

    /// As browsers do for video: BT.601, from 16 to 235.
    fn convert<const R: usize, const B: usize>(&mut self, pixels: &[u8], stride: usize) {
        let width = self.width;
        let rows = self.y.chunks_exact_mut(width * 2);
        let colors = self
            .u
            .chunks_exact_mut(width / 2)
            .zip(self.v.chunks_exact_mut(width / 2));
        for ((bright, (u, v)), two) in rows.zip(colors).zip(pixels.chunks(stride * 2)) {
            let (above, below) = two.split_at(stride);
            let (above, below) = (&above[..width * 4], &below[..width * 4]);
            let (first, second) = bright.split_at_mut(width);
            for (out, row) in [(first, above), (second, below)] {
                for (y, it) in out.iter_mut().zip(row.as_chunks::<4>().0) {
                    let [r, g, b] = [it[R], it[1], it[B]].map(i32::from);
                    *y = ((66 * r + 129 * g + 25 * b + 4224) >> 8) as u8;
                }
            }
            let squares = above
                .as_chunks::<8>()
                .0
                .iter()
                .zip(below.as_chunks::<8>().0);
            for ((u, v), (a, c)) in u.iter_mut().zip(v).zip(squares) {
                let sum = |i: usize| {
                    i32::from(a[i]) + i32::from(a[i + 4]) + i32::from(c[i]) + i32::from(c[i + 4])
                };
                let (r, g, b) = (sum(R), sum(1), sum(B));
                *u = ((-38 * r - 74 * g + 112 * b + 131_584) >> 10) as u8;
                *v = ((112 * r - 94 * g - 18 * b + 131_584) >> 10) as u8;
            }
        }
    }

    /// The same in fewer pixels, each the average of those it replaces.
    pub fn shrink(&self, width: usize, height: usize) -> Self {
        let half = |side: usize| side.div_ceil(2);
        let (from, to) = ((self.width, self.height), (width, height));
        let halves = (
            (half(self.width), half(self.height)),
            (half(width), half(height)),
        );
        Self {
            width,
            height,
            y: shrink(&self.y, from, to),
            u: shrink(&self.u, halves.0, halves.1),
            v: shrink(&self.v, halves.0, halves.1),
        }
    }

    /// The same, turned clockwise by so many quarters. Its sides must be even.
    pub fn turn(self, quarters: u32) -> Self {
        let (width, height) = (self.width, self.height);
        let turned = |plane: &[u8], by: usize| turn(plane, width / by, quarters);
        let (width, height) = match quarters % 4 {
            0 => return self,
            2 => (width, height),
            _ => (height, width),
        };
        Self {
            width,
            height,
            y: turned(&self.y, 1),
            u: turned(&self.u, 2),
            v: turned(&self.v, 2),
        }
    }

    /// Four bytes for each pixel, into `out`.
    pub fn write(&self, out: &mut Vec<u8>, order: Order) {
        out.resize(self.width * self.height * 4, 255);
        match order {
            Order::Rgba => self.unfold::<0, 2>(out),
            Order::Bgra => self.unfold::<2, 0>(out),
        }
    }

    fn unfold<const R: usize, const B: usize>(&self, out: &mut [u8]) {
        let (width, half) = (self.width, self.width.div_ceil(2));
        let rows = out
            .chunks_exact_mut(width * 4)
            .zip(self.y.chunks_exact(width));
        for (i, (out, bright)) in rows.enumerate() {
            let at = i / 2 * half;
            let (us, vs) = (&self.u[at..at + half], &self.v[at..at + half]);
            let pairs = out
                .chunks_mut(8)
                .zip(bright.chunks(2))
                .zip(us.iter().zip(vs));
            for ((out, bright), (u, v)) in pairs {
                let (u, v) = (i32::from(*u) - 128, i32::from(*v) - 128);
                let (red, green, blue) = (409 * v + 128, -100 * u - 208 * v + 128, 516 * u + 128);
                for (out, y) in out.as_chunks_mut::<4>().0.iter_mut().zip(bright) {
                    let y = 298 * (i32::from(*y) - 16);
                    out[R] = ((y + red) >> 8).clamp(0, 255) as u8;
                    out[1] = ((y + green) >> 8).clamp(0, 255) as u8;
                    out[B] = ((y + blue) >> 8).clamp(0, 255) as u8;
                    out[3] = 255;
                }
            }
        }
    }
}

fn turn(from: &[u8], width: usize, quarters: u32) -> Vec<u8> {
    let column = |x: usize| from.iter().skip(x).step_by(width);
    match quarters % 4 {
        0 => from.to_vec(),
        1 => (0..width).flat_map(|x| column(x).rev()).copied().collect(),
        2 => from.iter().rev().copied().collect(),
        _ => (0..width).rev().flat_map(column).copied().collect(),
    }
}

/// The largest size with even sides and about the same shape that is within
/// `most`.
pub fn fit(size: (usize, usize), most: (usize, usize)) -> (usize, usize) {
    let scale = (most.0 as f64 / size.0 as f64).min(most.1 as f64 / size.1 as f64);
    let side = |side: usize| ((side as f64 * scale.min(1.0)) as usize & !1).max(2);
    (side(size.0), side(size.1))
}

/// Which of `from` pixels each of `to` pixels covers, and how much of them.
fn spans(from: usize, to: usize) -> Vec<(usize, Vec<f32>)> {
    let span = |i: usize| {
        let (start, end) = (i * from, (i + 1) * from);
        let first = start / to;
        let parts = (first..end.div_ceil(to)).map(|it| {
            let part = end.min((it + 1) * to) - start.max(it * to);
            part as f32 / from as f32
        });
        (first, parts.collect())
    };
    (0..to).map(span).collect()
}

fn shrink(from: &[u8], size: (usize, usize), to: (usize, usize)) -> Vec<u8> {
    if size == to {
        return from.to_vec();
    }
    let (columns, rows) = (spans(size.0, to.0), spans(size.1, to.1));
    let mut out = Vec::with_capacity(to.0 * to.1);
    let mut sums = vec![0.0f32; size.0];
    for (first, parts) in rows {
        sums.fill(0.0);
        let covered = from[first * size.0..].chunks_exact(size.0);
        for (row, part) in covered.zip(parts) {
            for (sum, it) in sums.iter_mut().zip(row) {
                *sum += f32::from(*it) * part;
            }
        }
        out.extend(columns.iter().map(|(first, parts)| {
            let covered = sums[*first..].iter().zip(parts);
            (covered.map(|(sum, part)| sum * part).sum::<f32>() + 0.5) as u8
        }));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_come_back() {
        let colors = [
            [255, 0, 0],
            [0, 255, 0],
            [0, 0, 255],
            [255, 255, 255],
            [0, 0, 0],
            [90, 140, 30],
        ];
        for color in colors {
            for order in [Order::Rgba, Order::Bgra] {
                let mut pixel = [color[0], color[1], color[2], 255];
                if order == Order::Bgra {
                    pixel.swap(0, 2);
                }
                let pixels = pixel.repeat(6 * 4);
                let mut picture = Picture::default();
                picture.fill(&pixels, 24, 6, 4, order);
                let mut back = vec![];
                picture.write(&mut back, order);
                assert_eq!(back.len(), pixels.len());
                assert!(
                    back.iter().zip(&pixels).all(|(a, b)| a.abs_diff(*b) <= 3),
                    "{color:?}"
                );
            }
        }
    }

    #[test]
    fn turning_is_clockwise() {
        let mut picture = Picture::default();
        picture.resize(4, 2);
        picture.y = vec![1, 2, 3, 4, 5, 6, 7, 8];
        picture.u = vec![1, 2];
        let turned = picture.clone().turn(1);
        assert_eq!((turned.width, turned.height), (2, 4));
        assert_eq!(turned.y, [5, 1, 6, 2, 7, 3, 8, 4]);
        assert_eq!(turned.u, [1, 2]);
        let back = turned.turn(3);
        assert_eq!(back, picture);
        assert_eq!(picture.clone().turn(2).y, [8, 7, 6, 5, 4, 3, 2, 1]);
    }

    #[test]
    fn shrinking_averages() {
        let mut picture = Picture::default();
        picture.resize(6, 4);
        for (i, y) in picture.y.iter_mut().enumerate() {
            *y = [0, 100, 200][i % 6 / 2];
        }
        let small = picture.shrink(2, 2);
        assert_eq!((small.width, small.height), (2, 2));
        assert_eq!(small.y, [33, 167, 33, 167]);
        assert_eq!((small.u.len(), small.v[0]), (1, 128));
        assert_eq!(picture.shrink(6, 4), picture);

        assert_eq!(fit((3840, 2160), (1920, 1080)), (1920, 1080));
        assert_eq!(fit((1366, 768), (1920, 1080)), (1366, 768));
        assert_eq!(fit((5000, 101), (1920, 1080)), (1920, 38));
        assert_eq!(fit((9000, 3), (1920, 1080)), (1920, 2));
    }

    #[test]
    fn odd_sizes_and_wide_rows_are_fine() {
        let pixels = vec![200; 5 * 40];
        let mut picture = Picture::default();
        picture.fill(&pixels, 40, 7, 5, Order::Rgba);
        assert_eq!((picture.width, picture.height), (6, 4));
        picture.resize(7, 5);
        let mut back = vec![];
        picture.write(&mut back, Order::Rgba);
        assert_eq!(back.len(), 7 * 5 * 4);
    }
}

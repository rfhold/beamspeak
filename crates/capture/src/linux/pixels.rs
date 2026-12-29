//! Makes pictures of what cameras send. Nothing here may panic, as it is called
//! from C.

use beamspeak_native::Picture;

/// Rows of bytes, and how far apart they begin.
pub type Plane<'a> = (&'a [u8], usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// Brightness and colors take turns.
    Yuy2,
    /// Brightness, then both colors in turns.
    Nv12,
    /// Brightness, then one color after the other.
    I420,
}

/// `None` if something is missing. An odd row or column at the end is left out.
pub fn picture(layout: Layout, size: (usize, usize), planes: &[Plane]) -> Option<Picture> {
    let height = size.1;
    let (width, rows) = (size.0 & !1, height & !1);
    if width == 0 || rows == 0 {
        return None;
    }
    let mut picture = Picture::default();
    picture.resize(width, rows);
    let (first, stride) = *planes.first()?;
    // Often everything is in one piece.
    let plane = |index: usize, offset: usize, stride: usize| match planes.len() {
        1 => Some((first.get(offset..)?, stride)),
        _ => planes.get(index).copied(),
    };
    match layout {
        Layout::Yuy2 => {
            for (row, bright) in picture.y.chunks_exact_mut(width).enumerate() {
                let line = line((first, stride), row, width * 2)?;
                for (y, two) in bright.iter_mut().zip(line.as_chunks::<2>().0) {
                    *y = two[0];
                }
            }
            let colors = picture.u.chunks_exact_mut(width / 2);
            let colors = colors.zip(picture.v.chunks_exact_mut(width / 2));
            for (row, (u, v)) in colors.enumerate() {
                let line = line((first, stride), row * 2, width * 2)?;
                for ((u, v), four) in u.iter_mut().zip(v).zip(line.as_chunks::<4>().0) {
                    (*u, *v) = (four[1], four[3]);
                }
            }
        }
        Layout::Nv12 => {
            copy(&mut picture.y, (first, stride), width)?;
            let both = plane(1, stride * height, stride)?;
            let colors = picture.u.chunks_exact_mut(width / 2);
            let colors = colors.zip(picture.v.chunks_exact_mut(width / 2));
            for (row, (u, v)) in colors.enumerate() {
                let line = line(both, row, width)?;
                for ((u, v), two) in u.iter_mut().zip(v).zip(line.as_chunks::<2>().0) {
                    (*u, *v) = (two[0], two[1]);
                }
            }
        }
        Layout::I420 => {
            copy(&mut picture.y, (first, stride), width)?;
            let half = stride.div_ceil(2);
            let end = stride * height;
            let u = plane(1, end, half)?;
            let v = plane(2, end + half * height.div_ceil(2), half)?;
            copy(&mut picture.u, u, width / 2)?;
            copy(&mut picture.v, v, width / 2)?;
        }
    }
    Some(picture)
}

fn copy(out: &mut [u8], plane: Plane, width: usize) -> Option<()> {
    for (row, out) in out.chunks_exact_mut(width).enumerate() {
        out.copy_from_slice(line(plane, row, width)?);
    }
    Some(())
}

fn line<'a>((bytes, stride): Plane<'a>, row: usize, width: usize) -> Option<&'a [u8]> {
    let start = stride.checked_mul(row)?;
    bytes.get(start..start.checked_add(width)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: (usize, usize) = (4, 2);

    fn expected() -> Picture {
        Picture {
            width: 4,
            height: 2,
            y: vec![1, 2, 3, 4, 5, 6, 7, 8],
            u: vec![10, 11],
            v: vec![20, 21],
        }
    }

    #[test]
    fn all_layouts_give_the_same_picture() {
        let mixed = [1, 10, 2, 20, 3, 11, 4, 21, 0, 5, 10, 6, 20, 7, 11, 8, 21, 0];
        assert_eq!(
            picture(Layout::Yuy2, SIZE, &[(&mixed, 9)]),
            Some(expected())
        );
        let one = [1, 2, 3, 4, 5, 6, 7, 8, 10, 20, 11, 21];
        assert_eq!(picture(Layout::Nv12, SIZE, &[(&one, 4)]), Some(expected()));
        let two: [Plane; 2] = [(&one[..8], 4), (&one[8..], 4)];
        assert_eq!(picture(Layout::Nv12, SIZE, &two), Some(expected()));
        let one = [1, 2, 3, 4, 5, 6, 7, 8, 10, 11, 20, 21];
        assert_eq!(picture(Layout::I420, SIZE, &[(&one, 4)]), Some(expected()));
        let three: [Plane; 3] = [(&one[..8], 4), (&one[8..10], 2), (&one[10..], 2)];
        assert_eq!(picture(Layout::I420, SIZE, &three), Some(expected()));
    }

    #[test]
    fn missing_bytes_give_no_picture() {
        for layout in [Layout::Yuy2, Layout::Nv12, Layout::I420] {
            assert_eq!(picture(layout, SIZE, &[]), None);
            assert_eq!(picture(layout, SIZE, &[(&[0; 11], 4)]), None);
            assert_eq!(picture(layout, (1, 1), &[(&[0; 11], 4)]), None);
        }
    }
}

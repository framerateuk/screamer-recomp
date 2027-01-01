//! The whole picture on the computer's own GPU, in a window that is never shown: a scene, the game's picture over it,
//! its HUD at the view's sides, a fade, several sizes and render scales.

use super::*;
use crate::native::test_scene::TestScene;
use crate::window::Window;

/// One frame as `sr_runtime::vga` composes it, then its pixels.
struct Frame<'a> {
    game: (u32, u32),
    scene: Option<&'a TestScene>,
    /// The picture's pixels that follow the view's sides.
    sides: bool,
    dim: u8,
}

fn hidden_window(size: (u32, u32)) -> Window {
    use windows::Win32::UI::WindowsAndMessaging::*;
    let hwnd = unsafe { CreateWindowExW(WINDOW_EX_STYLE(0), windows::core::w!("STATIC"), windows::core::w!("test"), WS_POPUP, 0, 0, size.0 as i32, size.1 as i32, None, None, None, None) }.unwrap();
    Window {
        hwnd: hwnd.0 as isize,
        size: Arc::new(AtomicU64::new((size.0 as u64) << 32 | size.1 as u64)),
        closed: Default::default(),
        exclusive: Default::default(),
    }
}

/// A picture with lettering-like detail: RGB565 pixels and where it covers the 3D.
fn picture((w, h): (u32, u32), over_3d: bool) -> (Vec<u16>, Vec<bool>) {
    let mut px = Vec::new();
    let mut mask = Vec::new();
    for y in 0..h {
        for x in 0..w {
            px.push((x.wrapping_mul(2654435761) ^ y.wrapping_mul(40503)) as u16 | 0x0841);
            let hud = (y < h / 8 && (x / 3 + y / 2) % 3 != 0) || (y > h - h / 6 && (x < w / 5 || x > w - w / 4));
            mask.push(!over_3d || hud);
        }
    }
    (px, mask)
}

fn draw(b: &mut D3dBackend, f: &Frame, t: f64) {
    b.open(f.game.0, f.game.1).unwrap();
    if let Some(s) = f.scene {
        let mut fd = crate::native::FrameData::default();
        s.frame(t, &mut fd);
        fd.views.truncate(1);
        b.view(&fd).unwrap();
    }
    let (w, h) = f.game;
    let (px, mut mask) = picture(f.game, f.scene.is_some());
    let all = part(0, w, h, 0);
    if f.sides {
        let sides: Vec<bool> = mask.iter().enumerate().map(|(i, &m)| m && i as u32 / w > h / 2).collect();
        mask.iter_mut().zip(&sides).for_each(|(m, s)| *m &= !s);
        b.picture(f.game, &px, &mask, &[all], f.dim, &[]);
        b.picture(f.game, &px, &sides, &[part(0, w / 2, h, -1), part(w / 2, w, h, 1)], 0, &[]);
    } else {
        b.picture(f.game, &px, &mask, &[all], f.dim, &[]);
    }
    b.swap();
}

/// The pixels of the picture just shown.
fn pixels(b: &D3dBackend) -> (u32, u32, Vec<u32>) {
    let (srv, w, h) = match (&b.out, &b.scene) {
        (Some(o), _) => (&o.srv, o.width, o.height),
        (_, Some(s)) => (&s.srv, s.width, s.height),
        _ => panic!("no picture"),
    };
    unsafe {
        let tex: ID3D11Texture2D = srv.GetResource().unwrap().cast().unwrap();
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        tex.GetDesc(&mut desc);
        let sd = D3D11_TEXTURE2D_DESC { Usage: D3D11_USAGE_STAGING, BindFlags: 0, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, MiscFlags: 0, ..desc };
        let mut staging = None;
        b.device.CreateTexture2D(&sd, None, Some(&mut staging)).unwrap();
        let staging = staging.unwrap();
        b.ctx.CopyResource(&staging, &tex);
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        b.ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut m)).unwrap();
        let mut px = Vec::new();
        for y in 0..h {
            px.extend_from_slice(std::slice::from_raw_parts((m.pData as *const u8).add((y * m.RowPitch) as usize) as *const u32, w as usize));
        }
        b.ctx.Unmap(&staging, 0);
        (w, h, px)
    }
}

fn hash(px: &[u32]) -> u64 {
    px.iter().fold(0xcbf2_9ce4_8422_2325, |h, &p| (h ^ p as u64).wrapping_mul(0x0100_0000_01b3))
}

fn part(x0: u32, x1: u32, h: u32, anchor: i32) -> Part {
    Part { x0, x1, y0: 0, y1: h, anchor }
}

/// A race's picture on a wide screen: the 3D over the whole view, the HUD's halves at its sides texel for texel, a fade
/// that darkens the 3D and leaves the HUD; then a menu, in the middle between black sides.
#[test]
fn hud_at_the_sides_and_fades() {
    let scene = TestScene::build();
    let w = hidden_window((2560, 1080));
    let mut b = D3dBackend::new(&w, RenderSettings { aspect: crate::display::Aspect::Auto, filter: Filter::Nearest, vsync: false, ..Default::default() }).unwrap();
    b.scene(&scene.scene).unwrap();
    let game = (640, 480);
    let (source, mask) = picture(game, true);
    let mut shot = |race: bool, dim: u8| {
        draw(&mut b, &Frame { game, scene: race.then_some(&scene), sides: race, dim }, 1.0);
        let (w, h, px) = pixels(&b);
        assert_eq!((w, h), (2560, 1080));
        px
    };
    let light = |p: u32| (p & 255) + (p >> 8 & 255) + (p >> 16 & 255);
    // the pixel in the middle of the game's texel, moved to a side by `shift`
    let at = |px: &[u32], x: u32, y: u32, shift: i32| px[(((y as f32 + 0.5) * 2.25) as i32 * 2560 + 560 + shift + ((x as f32 + 0.5) * 2.25) as i32) as usize];
    let same = |p: u32, s: u16| {
        let s = s as u32;
        let of = [(s >> 11) * 255 / 31, (s >> 5 & 63) * 255 / 63, (s & 31) * 255 / 31];
        of.iter().enumerate().all(|(i, &c)| (p >> (8 * i) & 255).abs_diff(c) <= 2)
    };
    let (bright, faded, black) = (shot(true, 0), shot(true, 96), shot(true, 255));
    let mut hud = 0;
    for (i, &s) in source.iter().enumerate() {
        let (x, y) = (i as u32 % 640, i as u32 / 640);
        if y > 240 && mask[i] {
            let shift = if x < 320 { -560 } else { 560 };
            for px in [&bright, &faded, &black] {
                assert!(same(at(px, x, y, shift), s), "HUD texel {x}, {y}: {:#x}", at(px, x, y, shift));
            }
            hud += 1;
        }
    }
    assert!(hud > 10_000, "{hud}");
    // above the HUD's lower part, under its upper: the 3D alone, as wide as the view
    let mut sums = [0u64; 3];
    for y in 200..800 {
        for x in 0..2560 {
            let i = y * 2560 + x;
            let (a, f, k) = (light(bright[i]), light(faded[i]), light(black[i]));
            assert!(f <= a && k == 0, "{x}, {y}: {a} {f} {k}");
            [a, f, k].iter().zip(&mut sums).for_each(|(&v, s)| *s += v as u64);
        }
    }
    let kept = sums[1] as f64 / sums[0] as f64;
    assert!(sums[0] > 0 && (kept - (1.0 - 96.0 / 255.0)).abs() < 0.02, "{sums:?}");
    assert!((200..800).any(|y| light(bright[y * 2560 + 20]) > 0) && (200..800).any(|y| light(bright[y * 2560 + 2540]) > 0));
    let menu = shot(false, 0);
    for (i, &s) in picture(game, false).0.iter().enumerate() {
        assert!(same(at(&menu, i as u32 % 640, i as u32 / 640, 0), s));
    }
    assert!((0..1080).all(|y| (0..559).chain(2001..2560).all(|x| light(menu[y * 2560 + x]) == 0)));
}

/// Checksums of many frames, to compare two versions of the renderer on one computer (`--ignored --nocapture`).
#[test]
#[ignore]
fn checksums() {
    let of = |window: (u32, u32)| {
        let scene = TestScene::build();
        for scale in [100, 50, 150] {
            for filter in [Filter::Nearest, Filter::Bilinear] {
                let w = hidden_window(window);
                let mut b = D3dBackend::new(&w, RenderSettings { aspect: crate::display::Aspect::Auto, render_scale: scale, filter, vsync: false, ..Default::default() }).unwrap();
                b.scene(&scene.scene).unwrap();
                let mut sums = Vec::new();
                for (k, (game, race, sides, dim)) in
                    [((640, 480), false, false, 0), ((640, 480), true, true, 0), ((640, 480), true, true, 96), ((640, 480), true, false, 255), ((320, 200), false, false, 0), ((320, 200), true, true, 40), ((640, 480), false, false, 0)].into_iter().enumerate()
                {
                    draw(&mut b, &Frame { game, scene: race.then_some(&scene), sides, dim }, 1.0 + k as f64 * 0.37);
                    let (pw, ph, px) = pixels(&b);
                    sums.push(format!("{pw}x{ph}:{:016x}", hash(&px)));
                }
                println!("SUM {window:?} {scale} {filter:?} {}", sums.join(" "));
            }
        }
    };
    // (each size has its own device)
    std::thread::scope(|s| {
        for window in [(1280, 720), (1024, 768), (2560, 1080), (1365, 768)] {
            s.spawn(move || of(window));
        }
    });
}

/// The boxes of translucent black and the HUD's elements of a race as `sr_runtime::vga` finds them: at the view's sides
/// and in the middle, or (`whole`) one shade across the picture, stretched over the whole view, with text in the middle.
/// (key, x, y, width, height, strengths, anchor), (x0, x1, y0, y1, anchor)
fn race_layers((w, h): (u32, u32), whole: bool) -> (Vec<(u64, u32, u32, u32, u32, Vec<u8>, i32)>, Vec<(u32, u32, u32, u32, i32)>) {
    let (w8, h8) = (w / 8, h / 8);
    let shade = |key: u64, x: u32, y: u32, sw: u32, sh: u32, anchor: i32| {
        let alpha = (0..sw * sh).map(|i| if (i % sw / 5 + i / sw / 3) % 4 == 0 { 0 } else { 60 + (i % 3 * 50) as u8 }).collect();
        (key + w as u64, x, y, sw, sh, alpha, anchor)
    };
    if whole {
        (vec![shade(1000, 0, 2, w, h - 5, 2)], vec![(w8 * 3, w8 * 5, 0, h, 0)])
    } else {
        let boxes = vec![shade(2000, 3, h8 * 6 + 1, w8 + 5, h8 + 9, -1), shade(3000, w8 * 7 - 11, h8 - 7, w8 + 3, h8, 1), shade(4000, w8 * 3, h8 * 4, w8 * 2, 21, 0)];
        (boxes, vec![(0, w8 * 2, 0, h, -1), (w8 * 3, w8 * 5, 0, h, 0), (w8 * 6, w, 0, h8 * 7, 1), (w8 * 6 + 3, w - 1, h8 * 7, h, 1)])
    }
}

fn draw_race(b: &mut D3dBackend, game: (u32, u32), s: &TestScene, whole: bool, dim: u8, t: f64) {
    b.open(game.0, game.1).unwrap();
    let mut fd = crate::native::FrameData::default();
    s.frame(t, &mut fd);
    fd.views.truncate(1);
    b.view(&fd).unwrap();
    let (px, mask) = picture(game, true);
    let (shades, parts) = race_layers(game, whole);
    let parts: Vec<Part> = parts.into_iter().map(|(x0, x1, y0, y1, anchor)| Part { x0, x1, y0, y1, anchor }).collect();
    let shades: Vec<Shade> = shades.into_iter().map(|(key, x, y, w, h, alpha, anchor)| Shade { key, x, y, w, h, alpha, anchor }).collect();
    b.picture(game, &px, &mask, &parts, dim, &shades);
    b.swap();
}

/// Checksums of the HUD's elements and shades, as `checksums`.
#[test]
#[ignore]
fn shade_checksums() {
    let of = |window: (u32, u32)| {
        let scene = TestScene::build();
        for scale in [100, 50, 150] {
            for filter in [Filter::Nearest, Filter::Bilinear] {
                let w = hidden_window(window);
                let mut b = D3dBackend::new(&w, RenderSettings { aspect: crate::display::Aspect::Auto, render_scale: scale, filter, vsync: false, ..Default::default() }).unwrap();
                b.scene(&scene.scene).unwrap();
                let mut sums = Vec::new();
                for (k, (game, whole, dim)) in [((640, 480), false, 0), ((640, 480), false, 96), ((640, 480), true, 0), ((640, 480), true, 200), ((320, 200), false, 0), ((320, 200), true, 40)].into_iter().enumerate() {
                    draw_race(&mut b, game, &scene, whole, dim, 1.0 + k as f64 * 0.41);
                    let (pw, ph, px) = pixels(&b);
                    sums.push(format!("{pw}x{ph}:{:016x}", hash(&px)));
                }
                println!("SUM {window:?} {scale} {filter:?} {}", sums.join(" "));
            }
        }
    };
    std::thread::scope(|s| {
        for window in [(1280, 720), (1024, 768), (2560, 1080), (1365, 768)] {
            s.spawn(move || of(window));
        }
    });
}

//! Screamer's world as a scene for the native renderer (`sr_scene`), read from the game's memory.
//!
//! Screamer's engine is the ancestor of Screamer Rally's (`docs/re/native/world.md`, `polygons.md`): the same grid of
//! cells with two object lists, 40h-byte objects, models with parts (one detail level only), parts with a
//! vertex list (+1Ch), a texture-coordinate table (+24h, 6 bytes per vertex, indexed by the vertex offset) and
//! 16 polygon orders (+28h), polygons with a material word (+4, a byte offset into the material table), a vertex
//! count (+6) and vertex offsets (+8). Materials are 16-byte entries: +0 type, +4 frame list offset, +8 width,
//! +0Ch height; a frame list is a count, the average colour, then one texel offset per frame, into the same
//! block: 8-bit texels in rows of 256 bytes (the texture's u wraps inside its row), shown through the DAC
//! palette. The rasteriser's texel is `(u, v) * (width, height) / 256` (STARTH `d5643`), as Rally's.

use std::collections::BTreeMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::Machine;
use crate::cpu::HookFrame;
use crate::hooks::HookResult;
use crate::mem;
use sr_scene::{AnimSource, Blend, BlendFactor, Cull, Instance, Layer, Material, Mesh, MeshRange, Mipmaps, SceneData, TexAnim, TexFormat, TexGen, TextureData, Transform, Vertex};
use crate::transforms::{Affine, rotation};

/// Link addresses and projection of one program (STARTH or STARTL).
#[derive(Clone, Copy, Debug)]
pub struct Addrs {
    /// Row table pointer of the world grid.
    pub rows: u32,
    /// Model pointer table pointer; the material table pointer is the dword after it.
    pub models: u32,
    /// Camera structure pointer (angles +0, position +0Ch).
    pub camera: u32,
    /// Projection centre row.
    pub cy: u32,
    /// The world draw (`81ab0`: sky, cells, moving objects, sort, draw), the sky (`83ca8`), the cells'
    /// collection (`83354`: (distance, object) pairs from `list`, count at `count`).
    pub world_fn: u32,
    pub sky_fn: u32,
    pub cells_fn: u32,
    pub list: u32,
    pub count: u32,
    /// Back buffer pointer (640 bytes a row in STARTH), last row of the view, ground colour (four indices),
    /// sky picture pointer (512 x 256), the pitch's Q14 sine (`82c14`).
    pub back: u32,
    pub view_h: u32,
    pub ground: u32,
    pub sky_pic: u32,
    pub pitch: u32,
    /// Picture size, projection centre column and focal length (grid pixels).
    pub width: u32,
    pub height: u32,
    pub centre: f64,
    pub focal: f64,
    /// Rows of the picture per row of the game's projection: STARTH projects into a 640 x 400 view and shows it
    /// stretched over the picture's 480 rows (measured against its picture: y = 1.2 y', x = x').
    pub stretch: f64,
    /// Where the game keeps its shade tables' addresses (STARTH `258d0` builds them from the palette: colour x
    /// 0.75, the translucent HUD boxes, at the first; x 0.6 at the second).
    pub shade_tables: Option<(u32, u32)>,
    /// The moving objects' list (object pointers, 40000000h = left out, 0 = end), as the race frame passes it
    /// to the world draw.
    pub moving: u32,
    /// The game's palette (768 bytes, 6-bit), which its fades scale into the DAC (`27f35`) and its shade
    /// tables are built from (`2a629`); 0 = none known (the DAC is used).
    pub palette: u32,
    /// The selector of the light / shadow drawer's 64 KB blend table (type E0h polygons, `cd5e4`: each pixel
    /// becomes fs:[texel << 8 | pixel]); 0 = none known.
    pub blend_sel: u32,
}

pub const STARTH: Addrs = Addrs {
    rows: 0x102fa4,
    models: 0x121540,
    camera: 0x8a7ac,
    cy: 0x8a7dc,
    world_fn: 0x81ab0,
    sky_fn: 0x83ca8,
    cells_fn: 0x83354,
    list: 0x50330,
    count: 0x82488,
    back: 0x121528,
    view_h: 0x8a7c4,
    ground: 0x8a7bc,
    sky_pic: 0x1214e8,
    pitch: 0x824cc,
    width: 640,
    height: 480,
    centre: 319.0,
    focal: 256.0,
    stretch: 1.2,
    shade_tables: Some((0x25d1c, 0xccddc)),
    moving: 0x106350,
    palette: 0x10cf5c,
    blend_sel: 0x1214a0,
};

pub const STARTL: Addrs = Addrs {
    rows: 0x102fa0,
    models: 0x12153c,
    camera: 0x8a4fc,
    cy: 0x8a52c,
    world_fn: 0x81870,
    sky_fn: 0x83a68,
    cells_fn: 0x83114,
    list: 0x500f0,
    count: 0x82248,
    back: 0x121524,
    view_h: 0x8a514,
    ground: 0x8a50c,
    sky_pic: 0x1214e4,
    pitch: 0x8228c,
    width: 320,
    height: 200,
    centre: 159.0,
    stretch: 1.0,
    shade_tables: None,
    moving: 0,
    palette: 0,
    blend_sel: 0,
    // half STARTH's, as the picture (not yet checked against STARTL's transform)
    focal: 128.0,
};

/// The projection's reciprocal table is not the program's own (STARTH `4badc`, 1000000h / (z - 256)): at start-up
/// `8bcd8` puts the one from `TABS\PERSP01.TAB` (pointer at `1214ECh`) into the transform (`83664`) and the moving
/// objects' cull (`8abd3`): entry z (-65536 to 127) = 1000000h / (2z - 256), i.e. a focal length of 256 grid pixels
/// (STARTH) with the eye 128 behind the camera.
pub const EYE: f64 = 128.0;

static ADDRS: OnceLock<Addrs> = OnceLock::new();

pub fn addrs() -> Option<&'static Addrs> {
    ADDRS.get()
}

/// Install for one program (`cstart == 1`: STARTL).
pub fn install(m: &mut Machine, startl: bool) -> Result<(), String> {
    let a = if startl { STARTL } else { STARTH };
    let _ = ADDRS.set(a);
    if native_override() != Some(false) {
        if startl {
            crate::info!("s1 native: STARTH only for now (STARTL draws its own world)");
        } else {
            m.install_observer("s1 native: world draw (camera, scene)", a.world_fn, world_draw)?;
            m.install_observer("s1 native: sky (skipped under the native view)", a.sky_fn, sky)?;
            // after its first instruction (`call 830c8`, the visible cells: harmless), where it starts filling
            m.install_observer("s1 native: cell collection (skipped under the native view)", a.cells_fn + 5, cells)?;
            crate::vga::set_underlay(underlay);
            // the rasteriser's dispatch: under the native view the see-through polygons (type E0h: the shadows,
            // which darken what is under them) are skipped
            m.install_observer("s1 native: polygon dispatch (see-through types skipped)", 0x843b0, poly_types)?;
            crate::info!("s1 native: hooks in ({})", match native_override() { Some(_) => "forced on by SR_S1_NATIVE", None => "the renderer setting decides at each race's start" });
        }
    }
    Ok(())
}

/// The renderer setting: the Modern Renderer (the native view), else the game's own picture.
static MODERN: AtomicBool = AtomicBool::new(false);

/// Ask for the Modern Renderer, or the game's own picture. Takes effect at the next race.
pub fn set_modern_renderer(on: bool) {
    MODERN.store(on, Ordering::Relaxed);
}

/// The world through the native renderer: by the renderer setting, read at each race's start. `SR_S1_NATIVE` (tests) overrides it: `0` off (the
/// hooks not even installed), anything else on.
fn native_override() -> Option<bool> {
    static V: OnceLock<Option<bool>> = OnceLock::new();
    *V.get_or_init(|| std::env::var("SR_S1_NATIVE").ok().map(|v| v.trim() != "0"))
}

fn rd(a: u32) -> u32 {
    unsafe { mem::rd32(a) }
}
fn rd16s(a: u32) -> i32 {
    (unsafe { mem::rd16(a) }) as i16 as i32
}

/// The scene and what goes with it.
#[derive(Clone, Debug, Default)]
pub struct Build {
    pub scene: SceneData,
    /// Mesh of each model index (None: the model has no polygons).
    pub model_mesh: Vec<Option<u32>>,
    /// Models of moving objects: a mesh per part slot (in the part's own space, placed per frame from the
    /// object's part records); empty for the others.
    pub part_meshes: Vec<Vec<Option<u32>>>,
    /// The same parts as the painter draws them: per part slot its 16 order meshes and its centre (part +4).
    pub part_orders: Vec<Vec<Option<PaintPart>>>,
    /// Per static: the object's address (the moved-statics count in the log).
    pub objects: Vec<u32>,
    /// Objects of animated models (model +10h >= 0) and their meshes: placed per frame.
    pub animated: Vec<(u32, u32)>,
    pub summary: String,
}

/// The 256-entry palette as 0x00RRGGBB from the DAC's 6-bit values.
/// The game's own palette (`Addrs::palette`) when it holds one, else the DAC's: the colours at full
/// brightness, whatever fade the DAC is in.
fn game_palette(m: &Machine, a: &Addrs) -> [[u8; 3]; 256] {
    let at = if a.palette == 0 { 0 } else { m.img.link(a.palette) };
    source_palette(at).unwrap_or_else(crate::vga::palette)
}

fn source_palette(at: u32) -> Option<[[u8; 3]; 256]> {
    if at == 0 || !mem::readable(at, 768) {
        return None;
    }
    let b = unsafe { mem::slice(at, 768) };
    if b.iter().all(|&v| v & 63 == 0) {
        return None;
    }
    Some(std::array::from_fn(|i| [b[3 * i], b[3 * i + 1], b[3 * i + 2]]))
}

fn palette_of(dac: &[[u8; 3]; 256]) -> Box<[u32; 256]> {
    let mut p = Box::new([0u32; 256]);
    for (o, c) in p.iter_mut().zip(dac.iter()) {
        let e = |v: u8| ((v as u32 & 63) << 2) | ((v as u32 & 63) >> 4);
        *o = (e(c[0]) << 16) | (e(c[1]) << 8) | e(c[2]);
    }
    p
}

/// A texture of `w` x `h` texels at `at` (rows of 256 bytes, u wrapping inside the row).
fn texture(at: u32, w: u32, h: u32, pal: &[u32; 256]) -> Option<TextureData> {
    let base = at & !0xff;
    let u0 = at & 0xff;
    if w == 0 || h == 0 || w > 256 || h > 1024 || !mem::readable(base, 256 * h) {
        return None;
    }
    let mut px = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        for x in 0..w {
            px.push(unsafe { mem::rd8(base + 256 * y + ((u0 + x) & 0xff)) });
        }
    }
    Some(TextureData { width: w, height: h, format: TexFormat::Indexed8 { palette: Box::new(*pal) }, pixels: px, mipmaps: Mipmaps::None, key: None })
}

/// How far back the cars' wheel-arch panels are drawn (world units; Layer::Under).
const ARCH_PUSH: f32 = 100.0;

/// How far a car's overlay polygon is lifted off the polygon under it, per level (world units).
const OVERLAY_LIFT: f32 = 1.5;

/// The overlay level of each polygon of a part (`seen`: polygon offsets): 0 for none, else one more than the
/// highest level among the polygons drawn before it (in most of the part's 16 polygon orders) that lie in its
/// plane (same facing, within 1 unit) and overlap it (boxes).
fn overlay_levels(pd: u32, vl: u32, seen: &std::collections::BTreeSet<u32>) -> BTreeMap<u32, f32> {
    struct P {
        po: u32,
        n: [f64; 3],
        d: f64,
        lo: [f64; 3],
        hi: [f64; 3],
    }
    let mut polys = Vec::new();
    for &po in seen {
        let pr = pd + po;
        if !mem::readable(pr, 0x24) {
            continue;
        }
        let nv = unsafe { mem::rd16(pr + 6) } as u32;
        if !(3..=8).contains(&nv) {
            continue;
        }
        let n = [rd(pr + 0x14), rd(pr + 0x18), rd(pr + 0x1c)].map(|v| v as i32 as f64 / 16384.0);
        let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
        let mut d = 0.0;
        for j in 0..nv {
            let vo = unsafe { mem::rd16(pr + 8 + 2 * j) } as u32;
            let v = [rd16s(vl + vo), rd16s(vl + vo + 2), rd16s(vl + vo + 4)].map(|c| c as f64);
            if j == 0 {
                d = n[0] * v[0] + n[1] * v[1] + n[2] * v[2];
            }
            for c in 0..3 {
                lo[c] = lo[c].min(v[c]);
                hi[c] = hi[c].max(v[c]);
            }
        }
        polys.push(P { po, n, d, lo, hi });
    }
    // ranks in the 16 orders
    let mut ranks: BTreeMap<u32, Vec<i32>> = BTreeMap::new();
    for o in 0..16u32 {
        let ord = pd + rd(pd + 0x28 + 4 * o);
        for j in 0..4096u32 {
            if !mem::readable(ord + 2 * j, 2) {
                break;
            }
            let po = rd16s(ord + 2 * j);
            if po <= 0 {
                break;
            }
            ranks.entry(po as u32).or_insert_with(|| vec![-1; 16])[o as usize] = j as i32;
        }
    }
    let before = |a: u32, b: u32| -> bool {
        // a drawn before b in most orders holding both
        let (ra, rb) = (&ranks[&a], &ranks[&b]);
        let (mut yes, mut no) = (0, 0);
        for o in 0..16 {
            if ra[o] >= 0 && rb[o] >= 0 {
                if ra[o] < rb[o] { yes += 1 } else { no += 1 }
            }
        }
        yes > no
    };
    let n = polys.len();
    let coplanar = |a: &P, b: &P| -> bool {
        let dot = a.n[0] * b.n[0] + a.n[1] * b.n[1] + a.n[2] * b.n[2];
        dot > 0.995 && (a.d - b.d).abs() < 1.0 && (0..3).all(|c| a.lo[c] <= b.hi[c] + 0.5 && b.lo[c] <= a.hi[c] + 0.5)
    };
    // levels in drawing order (by the "before" relation among coplanar pairs; few, so a simple fixpoint)
    let mut level = vec![0u32; n];
    for _ in 0..8 {
        let mut changed = false;
        for i in 0..n {
            for j in 0..n {
                if i != j && coplanar(&polys[i], &polys[j]) && before(polys[j].po, polys[i].po) && level[i] < level[j] + 1 {
                    level[i] = level[j] + 1;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    polys.iter().zip(level).map(|(p, l)| (p.po, l.min(4) as f32)).collect()
}

/// The cars are drawn as the game paints them (painter's order, decals): over the scenery as if this much
/// nearer (world units), so a body dipping a little into the road is not cut by it.
const CAR_PULL: f32 = 32.0;

/// One polygon of a painted part: its own mesh, its first vertex and its record normal (part space), for the
/// game's facing test (`83843`).
#[derive(Clone, Debug)]
pub struct PaintPoly {
    mesh: u32,
    v0: [f64; 3],
    n: [f64; 3],
}

/// A part as the painter draws it: its 16 polygon orders (`8a848` picks one by the camera's octant), its
/// centre (part +4) and its name (part +68h).
#[derive(Clone, Debug)]
pub struct PaintPart {
    orders: Vec<Vec<PaintPoly>>,
    centre: [f64; 3],
    name: u32,
}

impl PaintPart {
    /// The polygons the game draws, in its order, for the camera at `local` (part space plus the centre, as
    /// `836ac` builds it): the octant's order, each polygon kept when the camera point pushed out x1.2 is not
    /// in front of it (`83843`: (v0 - E) . n >= 0; its record normals point inward).
    fn visible(&self, local: [f64; 3]) -> impl Iterator<Item = u32> + '_ {
        let e = local.map(|c| c * 1.2);
        self.orders[order_index(local)].iter().filter(move |p| (0..3).map(|c| (p.v0[c] - e[c]) * p.n[c]).sum::<f64>() >= 0.0).map(|p| p.mesh)
    }
}

/// The polygon order the game draws a part in (`8a848`): by the octant of the eye in the part's space.
fn order_index(e: [f64; 3]) -> usize {
    let (x, y, z) = (e[0], e[1], e[2]);
    let mut i = if y < 0.0 { 8 } else { 0 };
    if x >= 0.0 {
        if z >= 0.0 {
            i += (z <= x) as usize;
        } else {
            i += 2 + (-z > x) as usize;
        }
    } else if z < 0.0 {
        i += 4 + (-z <= -x) as usize;
    } else {
        i += 6 + (z > -x) as usize;
    }
    i
}

/// A part's place in the game's painter order (larger: drawn earlier), from its centre's distance and its name.
/// Parts with their own records (the cars, `8b1d4`): the distance, 4000 farther for three-letter names ending
/// in `i` (the black inner arches and tyres: always under the body) and 1000 for those ending in `x` (the
/// wheel faces); names starting `A`/`a` as they are. Parts placed by the model (`8b2fc`): half the distance,
/// names starting `Z` 2000h nearer.
fn part_sort_key(dist: f64, name: u32, own_records: bool) -> f64 {
    let b = name.to_le_bytes();
    let d = dist.round();
    if own_records {
        if b[0] == b'A' || b[0] == b'a' || b[3] != 0 {
            d
        } else if b[2] == b'i' {
            d + 4000.0
        } else if b[2] == b'x' {
            d + 1000.0
        } else {
            d
        }
    } else {
        (d / 2.0).floor() - if b[0] == b'Z' { 8192.0 } else { 0.0 }
    }
}

/// How far the cars' wheel faces are moved out of their tyre caps' plane (world units).
const WHEEL_FACE_LIFT: f32 = 3.0;

thread_local! { static WINDING: std::cell::RefCell<(u32, u32, u32, u32, u32)> = const { std::cell::RefCell::new((0, 0, 0, 0, 0)) }; }

/// Build the scene of the loaded track.
pub fn build(m: &Machine) -> Option<Build> {
    let a = addrs()?;
    let t = rd(m.img.link(a.models));
    let mt = rd(m.img.link(a.models + 4));
    let rows = rd(m.img.link(a.rows));
    if !mem::readable(t, 4) || !mem::readable(mt, 16) || !mem::readable(rows, 1024) {
        return None;
    }
    let started = std::time::Instant::now();
    let pal = palette_of(&game_palette(m, a));
    let light = blend_rows(m, a, &pal);
    let mut b = Build::default();
    let mut scene = SceneData::default();
    let sc = &mut scene;
    // materials by material word (and, for solid colours, the polygon's colour)
    let mut mats: BTreeMap<u64, Option<u32>> = BTreeMap::new();
    let mut types: BTreeMap<u32, u32> = BTreeMap::new();
    let mut material = |w: u32, colour: u8, sc: &mut SceneData| -> Option<u32> {
        let e = mt + w;
        // solid colours (type 80h/90h without a texture list: the cars' tyre treads and backs): the polygon's
        // palette index (record +2) filled flat (STARTH `d8b24`, the fill at `da758`)
        let solid = mem::readable(e, 16) && matches!(rd(e) & 0xf0, 0x80 | 0x90) && rd(e + 4) == 0;
        let key = w as u64 | if solid { (colour as u64 + 1) << 32 } else { 0 };
        if let Some(&id) = mats.get(&key) {
            return id;
        }
        let id = (|| {
            if !mem::readable(e, 16) {
                return None;
            }
            let (ty, fl, tw, th) = (rd(e), rd(e + 4), rd(e + 8), rd(e + 12));
            *types.entry(ty).or_default() += 1;
            if solid {
                let ti = sc.textures.len() as u32;
                sc.textures.push(TextureData { width: 1, height: 1, format: TexFormat::Indexed8 { palette: Box::new(*pal) }, pixels: vec![colour], mipmaps: Mipmaps::None, key: None });
                let mi = sc.materials.len() as u32;
                sc.materials.push(Material::opaque(ti).culled(Cull::CounterClockwise));
                return Some(mi);
            }
            if fl == 0 || !mem::readable(mt + fl, 12) {
                return None;
            }
            let first = rd(mt + fl + 8);
            let tex = texture(mt + first, tw.min(256), th, &pal)?;
            // lights and shadows (type E0h: the pixel under each texel through the blend table's row for it)
            if ty & 0xf0 == 0xe0 {
                // the lights and shadows: each texel's row of the blend table as (colour, factor), drawn
                // as out = colour + under x factor, in the painter's order with the cars
                let rows = light.as_ref()?;
                let mut px = Vec::with_capacity(tex.pixels.len() * 4);
                for &i in &tex.pixels {
                    let (c, k) = rows[i as usize];
                    px.extend_from_slice(&[c[0], c[1], c[2], k]);
                }
                let ti = sc.textures.len() as u32;
                sc.textures.push(TextureData { width: tex.width, height: tex.height, format: TexFormat::Rgba8, pixels: px, mipmaps: Mipmaps::None, key: None });
                let blend = Blend { src: BlendFactor::One, dst: BlendFactor::SrcAlpha };
                let mat = Material { layer: Layer::Decal { pull: CAR_PULL, stand: None }, ..Material::blended(Some(ti), blend) }.culled(Cull::CounterClockwise);
                let mi = sc.materials.len() as u32;
                sc.materials.push(mat);
                return Some(mi);
            }
            let ti = sc.textures.len() as u32;
            sc.textures.push(tex);
            // animated (frame list count > 1: the cars' states, flags, signs): the frame drawn is count x v >> 14,
            // v = object +20h >> 2, or the clock when +20h < 0 (STARTH `d5c40`, `8adac`), as Rally's; type A0h
            // by object +3Ch >> 16 (`dbbb8`)
            let count = rd(mt + fl).min(64);
            let mut anim = None;
            if count > 1 {
                let first_frame = sc.texture_frames.len() as u32;
                sc.texture_frames.push(ti);
                for f in 1..count {
                    let t = texture(mt + rd(mt + fl + 8 + 4 * f), tw.min(256), th, &pal).unwrap_or_else(|| sc.textures[ti as usize].clone());
                    sc.texture_frames.push(sc.textures.len() as u32);
                    sc.textures.push(t);
                }
                let source = if ty & 0xf0 == 0xa0 { AnimSource::Env } else { AnimSource::Phase };
                anim = Some(TexAnim { first: first_frame, count, source });
            }
            let mat = match ty & 0xf0 {
                // see-through types: texel 0 is a hole (their spans, `dcb37`: test al, al / je)
                // (texel 0 by its index, not its colour: the renderer keys by colour, and the palette repeats
                // entry 0's black, which the black cars' bodies use; holes all over the Porsche. These textures
                // get entry 0 changed to a colour the palette does not hold.)
                0x30..=0x70 => {
                    let key = [0xff00ffu32, 0x00ff00, 0xfe01fd, 0x01fe02].into_iter().find(|k| !pal[1..].contains(k)).unwrap_or(0xff00ff);
                    let frames: Vec<u32> = match &anim {
                        Some(a) => sc.texture_frames[a.first as usize..(a.first + a.count) as usize].to_vec(),
                        None => vec![ti],
                    };
                    for f in frames {
                        if let TexFormat::Indexed8 { palette } = &mut sc.textures[f as usize].format {
                            palette[0] = key;
                        }
                    }
                    Material::chroma_key(ti, key)
                }
                // reflections (car windows): texture coordinates from the view, per vertex (`c24e0`: the game's
                // mode 5 of Rally, the same formula), scrolled by the object's movement (`moving_scroll`)
                0xa0 => Material { texgen: TexGen::Reflection { scale: [1.0, 1.0], offset: [0.0, 0.0] }, ..Material::opaque(ti) },
                _ => Material::opaque(ti),
            };
            let mat = Material { anim, ..mat };
            // back faces: the polygon list builder (STARTH `83843`) draws a polygon only when its record normal
            // (+14h) points away from the camera; every polygon winds against that normal, so the faces drawn
            // are clockwise on screen (the view rotation is a reflection, -R^T), as in Rally
            let mat = mat.culled(Cull::CounterClockwise);
            let mi = sc.materials.len() as u32;
            sc.materials.push(mat);
            Some(mi)
        })();
        mats.insert(key, id);
        id
    };
    let mut n_models = 0u32;
    while n_models < 4096 {
        let p = rd(t + 4 * n_models);
        if p == u32::MAX || p < 0x10000 || !mem::readable(p, 0x60) {
            break;
        }
        n_models += 1;
    }
    let moving_models: std::collections::BTreeSet<u32> = moving_objects(m, a).into_iter().map(rd).collect();
    let (mut polys, mut skipped, mut folded, mut lifted) = (0u32, 0u32, 0u32, 0u32);
    let mut under_mats: BTreeMap<u32, u32> = BTreeMap::new();
    let mut decal_mats: BTreeMap<u32, u32> = BTreeMap::new();
    for i in 0..n_models {
        let md = rd(t + 4 * i);
        let np = rd(md + 0x14).min(16);
        let mut ranges: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        let mut verts: Vec<Vertex> = Vec::new();
        let per_part = moving_models.contains(&i);
        let mut part_meshes: Vec<Option<u32>> = if per_part { vec![None; np as usize] } else { Vec::new() };
        let mut part_orders: Vec<Option<PaintPart>> = if per_part { vec![None; np as usize] } else { Vec::new() };
        for k in 0..np {
            let (mut pverts, mut pranges): (Vec<Vertex>, BTreeMap<u32, Vec<u32>>) = (Vec::new(), BTreeMap::new());
            let off = rd(md + 0x18 + 4 * k);
            if off == 0 || off > 0x10_0000 || !mem::readable(md + off, 0x70) {
                continue;
            }
            let pd = md + off;
            let vl = md + rd(pd + 0x1c);
            let uvo = rd(pd + 0x24);
            let uvt = (uvo != u32::MAX).then_some(md + uvo);
            // part placement (Rally: model + [part +0Ch], angles +4, position +10h)
            let place = {
                let pl = md + rd(pd + 0x0c);
                if rd(pd + 0x0c) != 0 && mem::readable(pl, 0x1c) {
                    let g = |o: u32| rd(pl + o) as i32 as f64;
                    Affine::new(rotation([g(4), g(8), g(12)]), [g(0x10), g(0x14), g(0x18)])
                } else {
                    Affine::IDENTITY
                }
            };
            let wheel_face = per_part && rd(pd + 0x18) & 0x800 != 0;
            // the cars' black wheel-arch panels (part "fai"): the game draws them first, under the car's other
            // parts (part order by distance, `8b2c0`), and they reach out past the body and the wheels; drawn
            // as if ARCH_PUSH units farther (Layer::Under)
            let under = per_part && rd(pd + 0x68) & 0x00ff_ffff == u32::from_le_bytes(*b"fai\0");
            let mut seen = std::collections::BTreeSet::new();
            let mut poly_cache: BTreeMap<u32, (u32, Vec<Vertex>, Vec<bool>)> = BTreeMap::new();
            for o in 0..16u32 {
                let ord = pd + rd(pd + 0x28 + 4 * o);
                for j in 0..4096u32 {
                    if !mem::readable(ord + 2 * j, 2) {
                        break;
                    }
                    let po = rd16s(ord + 2 * j);
                    if po <= 0 {
                        break;
                    }
                    seen.insert(po as u32);
                }
            }
            // overlays: the cars' details (tail lights, trims, numbers) lie in the plane of the body polygon under
            // them; within a part the game draws them after it (the part's polygon orders), here each one that
            // shares the plane of a polygon drawn before it and overlaps it is lifted OVERLAY_LIFT units (per level)
            // to its visible side
            let lift: BTreeMap<u32, f32> = if per_part { overlay_levels(pd, vl, &seen) } else { BTreeMap::new() };
            lifted += lift.values().filter(|&&l| l > 0.0).count() as u32;
            for po in seen {
                let pr = pd + po;
                if !mem::readable(pr, 0x24) {
                    continue;
                }
                let w = unsafe { mem::rd16(pr + 4) } as u32;
                let n = unsafe { mem::rd16(pr + 6) } as u32;
                if !(3..=8).contains(&n) {
                    skipped += 1;
                    continue;
                }
                let Some(mi) = material(w, unsafe { mem::rd8(pr + 2) }, sc) else {
                    skipped += 1;
                    continue;
                };
                let nrm = [rd(pr + 0x14) as i32 as f32 / 16384.0, rd(pr + 0x18) as i32 as f32 / 16384.0, rd(pr + 0x1c) as i32 as f32 / 16384.0];
                // folded polygons: the game draws or culls a polygon whole, by its record normal (`83843`); a
                // fan triangle facing against that normal (a few twisted quads per car, folded 170-176
                // degrees: holes in the sides, an arch's black over a tyre) is turned to face with it
                let flip: Vec<bool> = {
                    let p = |j: u32| {
                        let vo = unsafe { mem::rd16(pr + 8 + 2 * j) } as u32;
                        [rd16s(vl + vo), rd16s(vl + vo + 2), rd16s(vl + vo + 4)].map(|c| c as f64)
                    };
                    (1..n - 1)
                        .map(|j| {
                            let (a0, a1, a2) = (p(0), p(j), p(j + 1));
                            let e1 = [a1[0] - a0[0], a1[1] - a0[1], a1[2] - a0[2]];
                            let e2 = [a2[0] - a0[0], a2[1] - a0[1], a2[2] - a0[2]];
                            let c = [e1[1] * e2[2] - e1[2] * e2[1], e1[2] * e2[0] - e1[0] * e2[2], e1[0] * e2[1] - e1[1] * e2[0]];
                            // the faces drawn wind against the record normal (`WINDING` below)
                            c[0] * nrm[0] as f64 + c[1] * nrm[1] as f64 + c[2] * nrm[2] as f64 > 0.0
                        })
                        .collect()
                };
                // ... except where the first triangle itself does (the record's normal reversed): left as they are
                let flip: Vec<bool> = if flip.first() == Some(&true) { vec![false; flip.len()] } else { flip };
                folded += flip.iter().filter(|&&f| f).count() as u32;
                if per_part {
                    let raw: Vec<Vertex> = (0..n)
                        .map(|j| {
                            let vo = unsafe { mem::rd16(pr + 8 + 2 * j) } as u32;
                            let p = [rd16s(vl + vo), rd16s(vl + vo + 2), rd16s(vl + vo + 4)].map(|c| c as f32);
                            let uv = uvt.map_or([0.0; 2], |u| [rd16s(u + vo) as f32 / 256.0, rd16s(u + vo + 2) as f32 / 256.0]);
                            Vertex { pos: p, normal: nrm, uv, color: [255; 4] }
                        })
                        .collect();
                    poly_cache.insert(po, (mi, raw, flip.clone()));
                    let base = pverts.len() as u32;
                    for j in 0..n {
                        let vo = unsafe { mem::rd16(pr + 8 + 2 * j) } as u32;
                        let mut p = [rd16s(vl + vo), rd16s(vl + vo + 2), rd16s(vl + vo + 4)].map(|c| c as f32);
                        // wheel faces (part flags 800h, one polygon) lie in the plane of their tyre's black cap
                        // (the inner part, "fli" etc.); the game draws them after it (nearer centre), here they
                        // are moved WHEEL_FACE_LIFT units to their visible side (against the record normal)
                        let up = if wheel_face { WHEEL_FACE_LIFT } else { 0.0 } + lift.get(&po).copied().unwrap_or(0.0) * OVERLAY_LIFT;
                        if up > 0.0 {
                            p = [0, 1, 2].map(|c| p[c] - up * nrm[c]);
                        }
                        let uv = uvt.map_or([0.0; 2], |u| [rd16s(u + vo) as f32 / 256.0, rd16s(u + vo + 2) as f32 / 256.0]);
                        pverts.push(Vertex { pos: p, normal: nrm, uv, color: [255; 4] });
                    }
                    let pmi = if under {
                        *under_mats.entry(mi).or_insert_with(|| {
                            let m = Material { layer: Layer::Under { push: ARCH_PUSH }, ..sc.materials[mi as usize] };
                            sc.materials.push(m);
                            sc.materials.len() as u32 - 1
                        })
                    } else {
                        mi
                    };
                    let r = pranges.entry(pmi).or_default();
                    for j in 1..n - 1 {
                        if flip[j as usize - 1] { r.extend_from_slice(&[base, base + j + 1, base + j]) } else { r.extend_from_slice(&[base, base + j, base + j + 1]) }
                    }
                }
                let base = verts.len() as u32;
                for j in 0..n {
                    let vo = unsafe { mem::rd16(pr + 8 + 2 * j) } as u32;
                    let p = [rd16s(vl + vo), rd16s(vl + vo + 2), rd16s(vl + vo + 4)].map(|c| c as f64);
                    let p = place.apply(p);
                    let uv = uvt.map_or([0.0; 2], |u| [rd16s(u + vo) as f32 / 256.0, rd16s(u + vo + 2) as f32 / 256.0]);
                    verts.push(Vertex { pos: p.map(|c| c as f32), normal: nrm, uv, color: [255; 4] });
                }
                // diagnostics: the winding's normal against the record's (placed like the vertices)
                if n >= 3 {
                    let v = |j: usize| verts[base as usize + j].pos.map(|c| c as f64);
                    let (a0, a1, a2) = (v(0), v(1), v(2));
                    let e1 = [a1[0] - a0[0], a1[1] - a0[1], a1[2] - a0[2]];
                    let e2 = [a2[0] - a0[0], a2[1] - a0[1], a2[2] - a0[2]];
                    let c = [e1[1] * e2[2] - e1[2] * e2[1], e1[2] * e2[0] - e1[0] * e2[2], e1[0] * e2[1] - e1[1] * e2[0]];
                    let nw = place.r;
                    let nr = [0, 1, 2].map(|i| (0..3).map(|j| nw[i][j] * nrm[j] as f64).sum::<f64>());
                    let d = c[0] * nr[0] + c[1] * nr[1] + c[2] * nr[2];
                    WINDING.with(|w| {
                        let mut w = w.borrow_mut();
                        if d > 0.0 { w.0 += 1 } else if d < 0.0 { w.1 += 1 } else { w.2 += 1 }
                        let len = (nr[0] * nr[0] + nr[1] * nr[1] + nr[2] * nr[2]).sqrt();
                        if len > 0.0 && nr[1].abs() > 0.9 * len {
                            if nr[1] > 0.0 { w.3 += 1 } else { w.4 += 1 }
                        }
                    });
                }
                let r = ranges.entry(mi).or_default();
                for j in 1..n - 1 {
                    if flip[j as usize - 1] { r.extend_from_slice(&[base, base + j + 1, base + j]) } else { r.extend_from_slice(&[base, base + j, base + j + 1]) }
                }
                polys += 1;
            }
            // the painter's meshes: one per polygon order of the part (`8a848` picks one by the eye's octant),
            // the polygons in that order, as decals (drawn in submission order, no depth among themselves)
            if per_part && !poly_cache.is_empty() {
                let mut poly_mesh: BTreeMap<u32, PaintPoly> = BTreeMap::new();
                let mut orders: Vec<Vec<PaintPoly>> = Vec::with_capacity(16);
                for o in 0..16u32 {
                    let ord = pd + rd(pd + 0x28 + 4 * o);
                    let mut list = Vec::new();
                    for j in 0..4096u32 {
                        if !mem::readable(ord + 2 * j, 2) {
                            break;
                        }
                        let po = rd16s(ord + 2 * j);
                        if po <= 0 {
                            break;
                        }
                        let Some((mi, raw, flip)) = poly_cache.get(&(po as u32)) else {
                            continue;
                        };
                        let p = poly_mesh.entry(po as u32).or_insert_with(|| {
                            let dm = *decal_mats.entry(*mi).or_insert_with(|| {
                                // not culled here: the game tests each polygon from the camera's point pushed out
                                // x1.2 (`83843`), which keeps nearly edge-on panels a cull from the eye drops (the
                                // Porsche's rear corners and doors); world_draw sends only the polygons it keeps
                                let m = Material { layer: Layer::Decal { pull: CAR_PULL, stand: None }, ..sc.materials[*mi as usize] }.culled(Cull::None);
                                sc.materials.push(m);
                                sc.materials.len() as u32 - 1
                            });
                            let mut mesh = Mesh { vertices: raw.clone(), ..Default::default() };
                            for j in 1..raw.len() as u32 - 1 {
                                if flip[j as usize - 1] { mesh.indices.extend_from_slice(&[0, j + 1, j]) } else { mesh.indices.extend_from_slice(&[0, j, j + 1]) }
                            }
                            mesh.ranges.push(MeshRange { material: dm, indices: 0..mesh.indices.len() as u32 });
                            sc.meshes.push(mesh);
                            PaintPoly { mesh: sc.meshes.len() as u32 - 1, v0: raw[0].pos.map(|c| c as f64), n: raw[0].normal.map(|c| c as f64) }
                        });
                        list.push(p.clone());
                    }
                    orders.push(list);
                }
                part_orders[k as usize] = Some(PaintPart { orders, centre: [rd16s(pd + 4), rd16s(pd + 6), rd16s(pd + 8)].map(|c| c as f64), name: rd(pd + 0x68) });
            }
            if !pverts.is_empty() {
                let mut mesh = Mesh { vertices: pverts, ..Default::default() };
                for (mi, idx) in pranges {
                    let s = mesh.indices.len() as u32;
                    mesh.indices.extend(idx);
                    mesh.ranges.push(MeshRange { material: mi, indices: s..mesh.indices.len() as u32 });
                }
                part_meshes[k as usize] = Some(sc.meshes.len() as u32);
                sc.meshes.push(mesh);
            }
        }
        b.part_meshes.push(part_meshes);
        b.part_orders.push(part_orders);
        if verts.is_empty() {
            // diagnostics: why a model has no mesh
            let parts: Vec<String> = (0..np)
                .map(|k| {
                    let off = rd(md + 0x18 + 4 * k);
                    let pd = md + off;
                    if off == 0 || off > 0x10_0000 || !mem::readable(pd, 0x70) {
                        return format!("[{off:#x}]");
                    }
                    let ord = pd + rd(pd + 0x28);
                    let po = if mem::readable(ord, 2) { rd16s(ord) } else { -99999 };
                    let (w, nv, ty) = if po > 0 && mem::readable(pd + po as u32, 8) {
                        let pr = pd + po as u32;
                        let w = unsafe { mem::rd16(pr + 4) } as u32;
                        (w, unsafe { mem::rd16(pr + 6) }, if mem::readable(mt + w, 16) { rd(mt + w) } else { u32::MAX })
                    } else {
                        (0, 0, 0)
                    };
                    format!("[{off:#x} flags {:#x} ord0 {:#x} po {po} w {w:#x} n {nv} type {ty:#x} fl {:#x}]", rd(pd + 0x18), rd(pd + 0x28), if mem::readable(mt + w, 16) { rd(mt + w + 4) } else { 0 })
                })
                .collect();
            crate::debug!("s1 scene: model {i} ({md:#x}) has no mesh: {np} parts {}", parts.join(" "));
            b.model_mesh.push(None);
            continue;
        }
        let mut mesh = Mesh { vertices: verts, ..Default::default() };
        for (mi, idx) in ranges {
            let s = mesh.indices.len() as u32;
            mesh.indices.extend(idx);
            mesh.ranges.push(MeshRange { material: mi, indices: s..mesh.indices.len() as u32 });
        }
        b.model_mesh.push(Some(sc.meshes.len() as u32));
        sc.meshes.push(mesh);
    }
    // statics: every object of every cell
    let mut cells = 0;
    for r in 0..256u32 {
        let row = rd(rows + 4 * r);
        if row as i32 <= 0 || !mem::readable(row, 1024) {
            continue;
        }
        for c in 0..256u32 {
            let cell = rd(row + 4 * c);
            if cell as i32 <= 0 || !mem::readable(cell, 0x28) {
                continue;
            }
            cells += 1;
            for list in 0..2u32 {
                let (base, n) = (rd(cell + 4 * list), rd(cell + 0x14 + 4 * list));
                if n > 10000 || !mem::readable(base, n * 0x40) {
                    continue;
                }
                for k in 0..n {
                    let o = base + 0x40 * k;
                    let model = rd(o);
                    let Some(Some(mesh)) = b.model_mesh.get(model as usize) else { continue };
                    if rd(rd(t + 4 * model) + 0x10) as i32 >= 0 {
                        // animated (model +10h = frame count): placed per frame
                        b.animated.push((o, *mesh));
                        continue;
                    }
                    sc.statics.push(Instance { phase: phase(o), ..Instance::new(*mesh, object_transform(o)) });
                    b.objects.push(o);
                }
            }
        }
    }
    b.scene = scene;
    WINDING.with(|w| crate::info!("s1 scene: winding against the record normal: {:?} (along, against, flat; level ones facing up, down)", *w.borrow()));
    let sc = &b.scene;
    b.summary = format!(
        "{} models ({} meshes), {polys} polygons ({skipped} skipped, {folded} folded triangles turned, {lifted} car overlays lifted), {} materials, {} textures, material types {:x?}, {cells} cells, {} statics, {} animated, {} ms",
        n_models,
        sc.meshes.len(),
        sc.materials.len(),
        sc.textures.len(),
        types,
        sc.statics.len(),
        b.animated.len(),
        started.elapsed().as_millis()
    );
    Some(b)
}

/// The reflection's scroll of a moving object (STARTH `c2297`..`c2473`): its movement since the last frame
/// (+8h - +24h), rotated by the camera's float matrix (v'_j = sum_i M[i][j] d_i), x 0.008, added to accumulators
/// (+30h, +34h, +38h, floats); the scroll is the first and third rounded, & FFh. The game updates them where it
/// draws the object, which under the native view it no longer does: kept here instead.
fn moving_scroll(state: &mut std::collections::HashMap<u32, ([i32; 3], [f32; 3])>, o: u32, m: &[f32; 9]) -> [f32; 2] {
    let pos = [rd(o + 8) as i32, rd(o + 0x0c) as i32, rd(o + 0x10) as i32];
    let e = state.entry(o).or_insert((pos, [0.0; 3]));
    let d = [0, 1, 2].map(|i| pos[i].wrapping_sub(e.0[i]) as f32);
    for j in 0..3 {
        let v = m[j] * d[0] + m[3 + j] * d[1] + m[6 + j] * d[2];
        e.1[j] += v * 0.008;
    }
    e.0 = pos;
    let r = |v: f32| (v.round_ties_even() as i64 & 0xff) as f32;
    [r(e.1[0]), r(e.1[2])]
}

/// The moving objects in the list at `a.moving` (cars, their shadows, traffic).
fn moving_objects(m: &Machine, a: &Addrs) -> Vec<u32> {
    let mut out = Vec::new();
    if a.moving == 0 {
        return out;
    }
    moving_from(m.img.link(a.moving), &mut out);
    out
}

fn moving_from(list: u32, out: &mut Vec<u32>) {
    for k in 0..512u32 {
        if !mem::readable(list + 4 * k, 4) {
            break;
        }
        let o = rd(list + 4 * k);
        if o == 0 {
            break;
        }
        if o & 0x4000_0000 == 0 && mem::readable(o, 0x40) {
            out.push(o);
        }
    }
}

/// An object's animation value for its textures (`8adac`): +20h >> 2, or -1 (the frame's clock) when negative.
fn phase(o: u32) -> i32 {
    let v = rd(o + 0x20) as i32;
    if v < 0 { -1 } else { v >> 2 }
}

/// A moving object's part slot `k` placed: the object's transform after the part record's (object + 40h +
/// 20h k: angles +8, position +14h; STARTH `8affc`).
fn part_transform(o: u32, k: u32) -> Transform {
    let r = o + 0x40 + 0x20 * k;
    let g = |j: u32| rd(r + j) as i32 as f64;
    let a = object_affine(o).after(&Affine::new(rotation([g(8), g(0x0c), g(0x10)]), [g(0x14), g(0x18), g(0x1c)]));
    let mut basis = [0f32; 9];
    for i in 0..3 {
        for j in 0..3 {
            basis[i * 3 + j] = a.r[i][j] as f32;
        }
    }
    Transform { basis, origin: a.t }
}

/// Model -> world of a world object: angles at +14h, +18h, +1Ch, position at +8, +0Ch, +10h.
pub fn object_affine(o: u32) -> Affine {
    let g = |k: u32| rd(o + k) as i32 as f64;
    Affine::new(rotation([g(0x14), g(0x18), g(0x1c)]), [g(8), g(0x0c), g(0x10)])
}

fn object_transform(o: u32) -> Transform {
    let a = object_affine(o);
    let mut basis = [0f32; 9];
    for i in 0..3 {
        for j in 0..3 {
            basis[i * 3 + j] = a.r[i][j] as f32;
        }
    }
    Transform { basis, origin: a.t }
}

// ---------------------------------------------------------------------------------------------------------------
// The native view under the game's picture (STARTH)

/// Palette indices the track textures never use (from a dump of the attract track), candidates for the
/// "3D here" key: the one least seen in the game's own pictures before the native view starts.
const KEY_CANDIDATES: [u8; 11] = [175, 184, 185, 186, 187, 188, 189, 190, 200, 201, 202];

#[derive(Default)]
struct Native {
    /// The scene built for `key` (track pointers), waiting for the backend / uploaded.
    built: Option<(u64, SceneData)>,
    /// Diagnostics: the statics' objects and their positions when the scene was built.
    snapshot: Vec<(u32, [i32; 3])>,
    /// Mesh per model index (`Build::model_mesh`), for the moving objects.
    model_mesh: Vec<Option<u32>>,
    part_meshes: Vec<Vec<Option<u32>>>,
    part_orders: Vec<Vec<Option<PaintPart>>>,
    /// Per moving object: its position at the last frame and the reflection's scroll accumulators (the game's
    /// object +24h and +30h, which it keeps only while it draws the object itself).
    scroll: std::collections::HashMap<u32, ([i32; 3], [f32; 3])>,
    uploaded: Option<u64>,
    failed: bool,
    /// Palette hash at the last world draws and how many in a row it stayed the same.
    pal_hash: u64,
    pal_same: u32,
    /// The camera and sky of the frame being drawn natively (set at its world draw, shown at the next present).
    frame: Option<FrameState>,
    drawing: bool,
    /// Uses of the key candidates in the pictures shown so far, and the key chosen.
    seen: [u64; KEY_CANDIDATES.len()],
    key: Option<u8>,
    /// The indices the game's shade tables turn the key into (see `shade_tables`), with their alpha.
    shades: [(u8, u8); 4],
    /// The game's palette (absolute address; 0 = the DAC) and the DAC's hash at the last world draw.
    src_pal: u32,
    race_dac: u64,
    /// The game's own palette at the last world draw (the DAC fades from it).
    race_src: Option<[[u8; 3]; 256]>,
    sky_texture: Option<u32>,
    frames: u64,
    frames_drawn: u64,
    /// The last native frames drawn, by the tag their picture carries in its first pixel (the game shows a
    /// picture a frame or more after drawing it).
    history: std::collections::VecDeque<(u8, FrameState)>,
    tag: u8,
    tag_misses: u64,
    /// The native view this race (the setting at its start) and the shown frame of the last world draw.
    on: bool,
    last_world: Option<u32>,
    /// 60 fps: how far the frames on screen are behind the game's steps (seconds; the most seen, slowly
    /// forgotten).
    lag: f64,
}

#[derive(Clone, Debug)]
struct FrameState {
    /// The moving objects (cars), placed as the frame was drawn.
    dynamics: Vec<Instance>,
    /// The game object of each of `dynamics` (for the in-between frames: the same object's same mesh).
    owners: Vec<u32>,
    /// When the frame's world was drawn (the game's step).
    at: std::time::Instant,
    /// Where in `dynamics` the painted parts (decals, in the game's order) start.
    painted: usize,
    /// The animation clock (`[12153c] & 3FFFh`).
    clock: u32,
    cam: [i32; 6],
    /// An in-between frame's camera (fractional angles and position), in place of `cam` for the view.
    cam_f: Option<[f64; 6]>,
    cy: f64,
    view_h: i32,
    ground: u8,
    pitch: i32,
}

static NATIVE: std::sync::Mutex<Option<Native>> = std::sync::Mutex::new(None);

fn with_native<R>(f: impl FnOnce(&mut Native) -> R) -> R {
    let mut g = NATIVE.lock().unwrap();
    f(g.get_or_insert_with(Native::default))
}

fn track_key(m: &Machine, a: &Addrs) -> u64 {
    let (r, t, mt) = (rd(m.img.link(a.rows)), rd(m.img.link(a.models)), rd(m.img.link(a.models + 4)));
    ((r as u64) << 40) ^ ((t as u64) << 20) ^ mt as u64
}

/// The light / shadow drawer's blend table as a premultiplied blend per texel value: each row t maps the pixel
/// under it to fs:[t << 8 | pixel] (STARTH: rows 20h-2Fh darken in 16 steps to black, the shadows; 00h-1Fh
/// lighten towards white and 30h-3Fh towards a tint, the lights). Fitted per row over the palette as
/// out = under x alpha + colour; drawn with (ONE, SRC_ALPHA).
fn blend_rows(m: &Machine, a: &Addrs, pal: &[u32; 256]) -> Option<Box<[([u8; 3], u8); 256]>> {
    if a.blend_sel == 0 {
        return None;
    }
    let sel = unsafe { mem::rd16(m.img.link(a.blend_sel)) };
    let base = m.sel.get(sel)?.base;
    if !mem::readable(base, 0x10000) {
        return None;
    }
    let table = unsafe { mem::slice(base, 0x10000) };
    let ch = |i: u8, c: usize| ((pal[i as usize] >> (16 - 8 * c)) & 0xff) as f64;
    let mut out = Box::new([([0u8; 3], 255u8); 256]);
    for t in 0..256usize {
        let row = &table[t * 256..t * 256 + 256];
        // one factor for the three channels, then each channel's added colour
        let (mut sxy, mut sxx) = (0.0, 0.0);
        for c in 0..3 {
            let mx = (0..256).map(|i| ch(i as u8, c)).sum::<f64>() / 256.0;
            let my = (0..256).map(|i| ch(row[i], c)).sum::<f64>() / 256.0;
            for i in 0..256 {
                let (x, y) = (ch(i as u8, c) - mx, ch(row[i], c) - my);
                sxy += x * y;
                sxx += x * x;
            }
        }
        let k = if sxx > 0.0 { (sxy / sxx).clamp(0.0, 1.0) } else { 1.0 };
        let add = [0, 1, 2].map(|c| {
            let d = (0..256).map(|i| ch(row[i], c) - k * ch(i as u8, c)).sum::<f64>() / 256.0;
            d.round().clamp(0.0, 255.0) as u8
        });
        out[t] = (add, (k * 255.0).round() as u8);
    }
    Some(out)
}

/// Whether `dac` is `src` faded: one non-decreasing curve takes every component of `src` to the DAC's (a
/// scale or a subtraction, as fades do), never brighter.
fn faded_from(dac: &[[u8; 3]; 256], src: &[[u8; 3]; 256]) -> bool {
    let mut curve = [None::<u8>; 64];
    for (d, s) in dac.iter().flatten().zip(src.iter().flatten()) {
        let (d, s) = (d & 63, s & 63);
        if d > s + 1 {
            return false;
        }
        match curve[s as usize] {
            Some(c) if c.abs_diff(d) > 1 => return false,
            Some(c) => curve[s as usize] = Some(c.max(d)),
            None => curve[s as usize] = Some(d),
        }
    }
    let mut last = 0u8;
    for c in curve.into_iter().flatten() {
        if c + 1 < last {
            return false;
        }
        last = last.max(c);
    }
    true
}

fn palette_hash() -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for c in crate::vga::palette().iter().flatten() {
        h = (h ^ *c as u64).wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// The world draw's start: decide whether this frame's world is native, keep its camera; build the scene of a
/// new track once its palette has settled (the race starts with a fade).
fn world_draw(m: &mut Machine, f: &mut HookFrame, tramp: u32) -> HookResult {
    let Some(a) = addrs() else { return HookResult::Resume(tramp) };
    // the renderer setting, read when a race starts (the first world draw after a gap: the menus between races)
    let now = crate::vga::frames_shown();
    let on = with_native(|n| {
        if n.last_world.is_none_or(|l| now.wrapping_sub(l) > 30) {
            n.on = native_override().unwrap_or_else(|| MODERN.load(Ordering::Relaxed));
            crate::info!("s1 native: race start, {}", if n.on { "Modern Renderer" } else { "original software renderer" });
        }
        n.last_world = Some(now);
        if !n.on {
            n.drawing = false;
            n.frame = None;
        }
        n.on
    });
    if !on {
        return HookResult::Resume(tramp);
    }
    let key = track_key(m, a);
    let ph = palette_hash();
    let need_build = with_native(|n| {
        if ph == n.pal_hash {
            n.pal_same += 1;
        } else {
            n.pal_hash = ph;
            n.pal_same = 0;
        }
        n.race_dac = ph;
        n.src_pal = if a.palette == 0 { 0 } else { m.img.link(a.palette) };
        n.race_src = source_palette(n.src_pal);
        // with the game's own palette known the scene is built at once (its colours do not depend on the fade);
        // else once the DAC has settled
        let settled = n.pal_same >= 15 || source_palette(n.src_pal).is_some();
        !n.failed && n.built.as_ref().map(|b| b.0) != Some(key) && settled
    });
    if need_build {
        if let Some(mut b) = build(m) {
            crate::info!("s1 native: scene: {}", b.summary);
            let sky = sky_texture(m, a);
            let st = sky.map(|t| {
                b.scene.textures.push(t);
                b.scene.textures.len() as u32 - 1
            });
            with_native(|n| {
                n.snapshot = b.objects.iter().map(|&o| (o, [rd(o + 8) as i32, rd(o + 0x0c) as i32, rd(o + 0x10) as i32])).collect();
                n.built = Some((key, b.scene));
                n.model_mesh = std::mem::take(&mut b.model_mesh);
                n.part_meshes = std::mem::take(&mut b.part_meshes);
                n.part_orders = std::mem::take(&mut b.part_orders);
                n.sky_texture = st;
            });
        }
    }
    let cam = rd(m.img.link(a.camera));
    let ready = with_native(|n| n.uploaded == Some(key));
    let state = (ready && mem::readable(cam, 0x18)).then(|| FrameState {
        dynamics: Vec::new(),
        owners: Vec::new(),
        at: STEP_AT.lock().unwrap().unwrap_or_else(std::time::Instant::now),
        painted: 0,
        clock: rd(m.img.link(0x12153c)) & 0x3fff,
        cam: [0, 1, 2, 3, 4, 5].map(|k| rd(cam + 4 * k) as i32),
        cam_f: None,
        cy: rd(m.img.link(a.cy)) as i32 as f64,
        view_h: rd(m.img.link(a.view_h)) as i32,
        ground: rd(m.img.link(a.ground)) as u8,
        pitch: rd(m.img.link(a.pitch)) as i32,
    });
    // the moving objects (eax: the list, `106350`: object pointers, 40000000h = left out, 0 = end) are drawn
    // natively: their meshes placed as the statics', and the game's cull told there are none (-1)
    let mut state = state;
    if let Some(fs) = state.as_mut() {
        let list = f.eax;
        // the camera's float matrix (`8ad60`, built by `8acdf`) for the reflections' scroll
        let cm: [f32; 9] = std::array::from_fn(|i| f32::from_bits(rd(m.img.link(0x8ad60) + 4 * i as u32)));
        let eye = eye_of(fs.cam);
        let cam_pos = [3, 4, 5].map(|i| fs.cam[i] as f64);
        // the camera's matrices as the game keeps them ([8a7ach]: +18h the inverse, +48h the forward, x16384)
        let (cam_inv, cam_fwd) = {
            let cb = rd(m.img.link(0x8a7ac));
            let blk = |off: u32| -> [[f64; 3]; 3] { std::array::from_fn(|r| std::array::from_fn(|c| rd(cb + off + 4 * (3 * r + c) as u32) as i32 as f64 / 16384.0)) };
            if cb != 0 && mem::readable(cb + 0x18, 0x60) {
                (blk(0x18), blk(0x48))
            } else {
                let rr = rotation([fs.cam[0] as f64 + 1.0, fs.cam[1] as f64 + 1.0, fs.cam[2] as f64 + 1.0]);
                // (inverse = transpose: back exactly where it started)
                let f: [[f64; 3]; 3] = std::array::from_fn(|r| std::array::from_fn(|c| rr[r][c]));
                let i: [[f64; 3]; 3] = std::array::from_fn(|r| std::array::from_fn(|c| rr[c][r]));
                (i, f)
            }
        };
        let mut painted: Vec<(f64, f64, u32, Instance)> = Vec::new();
        with_native(|n| {
            let mut missing = 0;
            for k in 0..512u32 {
                if !mem::readable(list + 4 * k, 4) {
                    break;
                }
                let o = rd(list + 4 * k);
                if o == 0 {
                    break;
                }
                if o & 0x4000_0000 != 0 || !mem::readable(o, 0x20) {
                    continue;
                }
                let scroll = moving_scroll(&mut n.scroll, o, &cm);
                let ph = phase(o);
                if let Some(parts) = n.part_meshes.get(rd(o) as usize).filter(|p| !p.is_empty()) {
                    // painted as the game does (`8b2c0`, `8a848`): each part in the polygon order of the eye's
                    // octant, the parts far to near by their centres, the objects far to near
                    let od = (0..3).map(|c| (rd(o + 8 + 4 * c as u32) as i32 as f64 - eye[c]).powi(2)).sum::<f64>().sqrt();
                    let orders = n.part_orders.get(rd(o) as usize);
                    // (cars: the parts' own records, `8affc`; else the model's placements, `8b0e8`)
                    let own = rd(o + 0x40) & 0x4000_0000 == 0;
                    for (k, mesh) in parts.iter().enumerate() {
                        let t = part_transform(o, k as u32);
                        match orders.and_then(|p| p.get(k)).and_then(|p| p.as_ref()) {
                            Some(part) => {
                                let (centre, name) = (part.centre, part.name);
                                let r = &t.basis;
                                // the polygon order: by the camera's position (not the eye's) in the part's space plus
                                // the part's centre (`836ac`: the view-to-part translation + part +4, then x1.2)
                                // (the game's way: the part into view space by the camera's matrix, then back by its
                                // separately built inverse; the two differ a little, enough to move the camera a few
                                // units sideways, which decides the order when it is right behind a car)
                                let d = [0, 1, 2].map(|c| t.origin[c] - cam_pos[c]);
                                let v = [0, 1, 2].map(|i| (0..3).map(|k| cam_fwd[k][i] * d[k]).sum::<f64>());
                                let w = [0, 1, 2].map(|i| -(0..3).map(|k| cam_inv[k][i] * v[k]).sum::<f64>());
                                let local = [0, 1, 2].map(|j| (0..3).map(|i| r[i * 3 + j] as f64 * w[i]).sum::<f64>() + centre[j]);
                                let wc = [0, 1, 2].map(|i| t.origin[i] + (0..3).map(|j| r[i * 3 + j] as f64 * centre[j]).sum::<f64>());
                                let pd = part_sort_key((0..3).map(|c| (wc[c] - eye[c]).powi(2)).sum::<f64>().sqrt(), name, own);
                                for mesh in part.visible(local) {
                                    painted.push((od, pd, o, Instance { phase: ph, scroll, ..Instance::new(mesh, t) }));
                                }
                            }
                            None => {
                                if let Some(mesh) = mesh {
                                    fs.dynamics.push(Instance { phase: ph, scroll, ..Instance::new(*mesh, t) });
                                    fs.owners.push(o);
                                }
                            }
                        }
                    }
                    continue;
                }
                match n.model_mesh.get(rd(o) as usize) {
                    Some(Some(mesh)) => {
                        fs.dynamics.push(Instance { phase: ph, scroll, ..Instance::new(*mesh, object_transform(o)) });
                        fs.owners.push(o);
                    }
                    _ => {
                        missing += 1;
                        if n.frames_drawn % 300 == 0 {
                            let t = rd(m.img.link(a.models));
                            let md = rd(t + 4 * (rd(o) & 0xfff));
                            crate::debug!(
                                "s1 native: moving object {o:#x} model {:#x} flags {:#x} (table {t:#x}: {md:#x}), {} meshes",
                                rd(o), rd(o + 4), n.model_mesh.len()
                            );
                        }
                    }
                }
            }
            if missing > 0 && n.frames_drawn % 300 == 0 {
                crate::debug!("s1 native: {missing} moving objects without a mesh");
            }
        });
        painted.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.total_cmp(&a.1)));
        fs.painted = fs.dynamics.len();
        fs.owners.extend(painted.iter().map(|p| p.2));
        fs.dynamics.extend(painted.into_iter().map(|p| p.3));
        f.eax = u32::MAX;
    }
    let drawn = with_native(|n| {
        n.drawing = state.is_some();
        if state.is_some() {
            n.frame = state.clone();
            n.frames_drawn += 1;
        }
        n.frames_drawn
    });
    if drawn % 60 == 0 {
        with_native(|n| {
            let (mut moved, mut worst) = (0u32, [0i32; 3]);
            for (o, p) in &n.snapshot {
                let now = [rd(o + 8) as i32, rd(o + 0x0c) as i32, rd(o + 0x10) as i32];
                if now != *p {
                    moved += 1;
                    if (now[1] - p[1]).abs() >= worst[1].abs() {
                        worst = [now[0] - p[0], now[1] - p[1], now[2] - p[2]];
                    }
                }
            }
            crate::debug!("s1 native: drawn {drawn}: {moved} of {} statics moved since the build (largest y change {worst:?})", n.snapshot.len());
        });
    }
    if let Some(fs) = state.as_ref().filter(|_| drawn % 30 == 0) {
        crate::debug!("s1 native: drawn {drawn}: cy {} view_h {} pitch {} ground {} cam {:?}", fs.cy, fs.view_h, fs.pitch, fs.ground, fs.cam);
    }
    HookResult::Resume(tramp)
}

/// The game's shade tables (translucent HUD boxes, shadows: each pixel through a table of darker colours) turn
/// the key into a real colour. Each table's entry for the key is pointed at an index of its own instead (an
/// unused colour no entry maps to), which the picture then lets the native view show through, darkened.
fn shade_tables(m: &Machine, a: &Addrs, key: u8) -> [(u8, u8); 4] {
    // the first table (x 0.75) can be applied more than once (the "Play again?" screen: three times over the
    // whole view, `21a54`; boxes twice): the key steps through one colour per pass, darker each time
    // (1 - 0.75^n); the second (x 0.6) once
    const ALPHA: [u8; 4] = [64, 112, 148, 102];
    let Some((p0, p1)) = a.shade_tables else { return [(0, 0); 4] };
    let tabs = [rd(m.img.link(p0)), rd(m.img.link(p1))];
    if tabs.iter().any(|&t| !mem::readable(t, 256)) {
        return [(0, 0); 4];
    }
    let mut tabs = tabs.map(|t| unsafe { mem::slice_mut(t, 256) });
    let taken = |c: u8| tabs.iter().any(|t| (0..256).any(|i| !KEY_CANDIDATES.contains(&(i as u8)) && t[i] == c));
    let free: Vec<u8> = KEY_CANDIDATES.iter().copied().filter(|&c| c != key && !taken(c)).collect();
    let [c1, c2, c3, e1] = match free.get(..4) {
        Some(&[c1, c2, c3, e1]) => [c1, c2, c3, e1],
        _ => return [(0, 0); 4],
    };
    for t in tabs.iter_mut() {
        for d in [c1, c2, c3, e1] {
            t[d as usize] = d;
        }
    }
    tabs[0][key as usize] = c1;
    tabs[0][c1 as usize] = c2;
    tabs[0][c2 as usize] = c3;
    tabs[1][key as usize] = e1;
    [(c1, ALPHA[0]), (c2, ALPHA[1]), (c3, ALPHA[2]), (e1, ALPHA[3])]
}

/// The sky: under the native view the back buffer is filled with the key instead (the view's rows), so that
/// only what the game draws over it (cars, smoke, the HUD) covers the native picture.
fn sky(m: &mut Machine, _: &mut HookFrame, tramp: u32) -> HookResult {
    let Some(a) = addrs() else { return HookResult::Resume(tramp) };
    let Some((k, tag)) = with_native(|n| {
        if !n.drawing {
            return None;
        }
        let k = n.key.unwrap_or(KEY_CANDIDATES[0]);
        n.shades = shade_tables(m, a, k);
        // the frame's tag (never the key), kept with its camera
        n.tag = n.tag.wrapping_add(1);
        if n.tag == k {
            n.tag = n.tag.wrapping_add(1);
        }
        let fs = n.frame.clone()?;
        n.history.push_back((n.tag, fs));
        while n.history.len() > 8 {
            n.history.pop_front();
        }
        Some((k, n.tag))
    }) else {
        return HookResult::Resume(tramp);
    };
    let back = rd(m.img.link(a.back));
    let rows = (rd(m.img.link(a.view_h)) as i32 + 1).clamp(0, a.height as i32) as u32;
    let n = a.width * rows;
    if mem::readable(back, n) {
        let b = unsafe { mem::slice_mut(back, n) };
        b.fill(k);
        b[0] = tag;
    }
    HookResult::Return(0)
}

/// The cells' collection: none under the native view (the moving objects are still collected after it).
fn cells(m: &mut Machine, f: &mut HookFrame, tramp: u32) -> HookResult {
    let Some(a) = addrs() else { return HookResult::Resume(tramp) };
    if !with_native(|n| n.drawing) {
        return HookResult::Resume(tramp);
    }
    f.edi = m.img.link(a.list);
    unsafe { mem::wr32(m.img.link(a.count), 0) };
    HookResult::Return(0)
}

/// The sky picture (512 x 256 indices) as a texture.
fn sky_texture(m: &Machine, a: &Addrs) -> Option<TextureData> {
    let p = rd(m.img.link(a.sky_pic));
    if !mem::readable(p, 512 * 256) {
        return None;
    }
    let px = unsafe { mem::slice(p, 512 * 256) }.to_vec();
    Some(TextureData { width: 512, height: 256, format: TexFormat::Indexed8 { palette: palette_of(&game_palette(m, a)) }, pixels: px, mipmaps: Mipmaps::None, key: None })
}

/// At every shown frame (`vga::frame`): upload a new scene, draw the native view of the frame the picture
/// shows, and give the key its pixels carry where the world goes.
fn underlay(b: &mut dyn crate::backend::Backend, size: (u32, u32), pixels: &mut [u8]) -> Option<crate::vga::Layer> {
    let a = addrs()?;
    let mut g = NATIVE.lock().unwrap();
    let n = g.get_or_insert_with(Native::default);
    // the original renderer this race: the game's own picture alone
    if !n.on {
        n.history.clear();
        return None;
    }
    if n.key.is_none() {
        for (c, k) in n.seen.iter_mut().zip(KEY_CANDIDATES) {
            *c += pixels.iter().filter(|&&i| i == k).count() as u64;
        }
    }
    if let Some((key, scene)) = &n.built {
        if n.uploaded != Some(*key) && !n.failed {
            match b.scene(scene) {
                Ok(()) => {
                    n.uploaded = Some(*key);
                    if n.key.is_none() {
                        let i = (0..KEY_CANDIDATES.len()).min_by_key(|&i| n.seen[i]).unwrap();
                        n.key = Some(KEY_CANDIDATES[i]);
                        crate::info!("s1 native: key index {} (seen {} times before)", KEY_CANDIDATES[i], n.seen[i]);
                    }
                }
                Err(e) => {
                    crate::warn!("s1 native: the renderer refused the scene: {e}");
                    n.failed = true;
                }
            }
        }
    }
    // the camera of the frame this picture shows: by the tag in its first pixel (then hidden), else the last
    let latest = n.frame.take();
    if size != (a.width, a.height) || n.history.is_empty() {
        return None;
    }
    // a picture without the key shows no world (menus, their still backdrops): no native view either, or the
    // last one stays beside the picture
    // (the shade colours count as the key: "Play again?" darkens the last race picture through the shade table)
    // (only while the DAC is as at the last world draw: the menus' pictures can use those indices for colours
    // of their own)
    let dac = crate::vga::palette();
    // (or a fade of it: the race starts fading in and "Play again?" ends fading out, the DAC changing after the
    // world draw; without this the shade colours showed as they are, the minimap's box peach, the screen purple)
    let race_pal = palette_hash() == n.race_dac || n.race_src.is_some_and(|sp| faded_from(&dac, &sp));
    if let Some(k) = n.key {
        let shades = n.shades.map(|s| s.0);
        if !pixels[1..].iter().any(|&i| i == k || (race_pal && i != 0 && shades.contains(&i))) {
            return None;
        }
    }
    // the fade: the DAC against the game's palette dims the native view as it dims the picture
    let src = source_palette(n.src_pal);
    let dim = src.map_or(0, |sp| {
        let sum = |p: &[[u8; 3]; 256]| p.iter().flatten().map(|&v| (v & 63) as u32).sum::<u32>();
        let (d, s) = (sum(&dac), sum(&sp));
        if s == 0 || d >= s {
            0
        } else {
            (((s - d) as f64 / s as f64 * 255.0).round() as u32 & !7).min(255) as u8
        }
    });
    let tag = pixels[0];
    let fs = match n.history.iter().rev().find(|h| h.0 == tag) {
        Some(h) => h.1.clone(),
        None => {
            n.tag_misses += 1;
            latest.unwrap_or_else(|| n.history.back().unwrap().1.clone())
        }
    };
    // 60 fps: the world one game step late, between the frame before this picture's and its own, at the time
    // the picture is expected on screen
    let fs = if crate::interp::enabled() {
        // (the same moment again while the game stands still: the lag as it was)
        let mut lag = n.lag;
        let shown = in_between(&n.history, tag, crate::vga::show_at(), &mut lag, crate::vga::standing_still()).unwrap_or(fs);
        n.lag = lag;
        shown
    } else {
        fs
    };
    if let Some(k) = n.key {
        pixels[0] = k;
    }
    let fd = frame_data(a, &fs, n.sky_texture, &src.unwrap_or(dac));
    n.frames += 1;
    if let Err(e) = b.view(&fd) {
        crate::warn!("s1 native: {e}");
        return None;
    }
    if n.frames == 1 || n.frames % 600 == 0 {
        crate::debug!("s1 native: frame {}: camera {:?}, tag {tag} (behind by {:?}), {} pictures without a tag", n.frames, fs.cam, n.history.iter().rev().position(|h| h.0 == tag), n.tag_misses);
    }
    n.key.map(|key| crate::vga::Layer { key, shades: if race_pal { n.shades } else { [(0, 0); 4] }, dim })
}

/// The frame shown at `at`: the game's world at `at` less the steady lag, between the two steps either side of
/// that time (a and b; the step of the picture tagged `tag` at the latest), by the steps' times (the tick clock's).
/// None: no frame before it, a gap (more than 0.1 s: a pause, the menus) or a camera
/// cut (the views change). Blended: the camera (angles the short way round), its centre row and pitch, and each
/// instance found in both frames (the same object's same mesh): position, and rotation as quaternions; the rest is
/// b's.
fn in_between(
    history: &std::collections::VecDeque<(u8, FrameState)>,
    tag: u8,
    at: std::time::Instant,
    lag: &mut f64,
    still: bool,
) -> Option<FrameState> {
    let last = history.iter().rposition(|h| h.0 == tag)?;
    // the frames on screen trail the steps by a steady time: the most they have had to (the latest frame before
    // the next step's picture), forgotten at about 20 ms a second
    let newest = history[last].1.at;
    let seen = at.saturating_duration_since(newest).as_secs_f64().min(0.1);
    if !still {
        *lag = seen.max(*lag - 0.0003);
    }
    let w = at.checked_sub(std::time::Duration::from_secs_f64(*lag))?;
    // the two steps either side of that time (this picture's step at the latest)
    let mut i = last;
    while i > 1 && history[i - 1].1.at > w {
        i -= 1;
    }
    let (a, b) = (&history.get(i.checked_sub(1)?)?.1, &history[i].1);
    let gap = b.at.checked_duration_since(a.at)?.as_secs_f64();
    if !(0.001..=0.1).contains(&gap) {
        return None;
    }
    let turn = |x: i32, y: i32| (y - x + 1024).rem_euclid(2048) - 1024;
    let moved = (3..6).map(|k| (b.cam[k] as f64 - a.cam[k] as f64).powi(2)).sum::<f64>().sqrt();
    if moved > 3000.0 || (0..3).any(|k| turn(a.cam[k], b.cam[k]).abs() > 160) {
        return None;
    }
    let t = (w.saturating_duration_since(a.at).as_secs_f64() / gap).clamp(0.0, 1.0);
    let mut f = b.clone();
    let mut c = [0f64; 6];
    for k in 0..3 {
        c[k] = a.cam[k] as f64 + turn(a.cam[k], b.cam[k]) as f64 * t;
        c[k + 3] = a.cam[k + 3] as f64 + (b.cam[k + 3] - a.cam[k + 3]) as f64 * t;
    }
    f.cam_f = Some(c);
    // (the sky's scroll and the logs: the nearest whole angles)
    f.cam = c.map(|v| v.round() as i32);
    f.cy = a.cy + (b.cy - a.cy) * t;
    f.pitch = (a.pitch as f64 + (b.pitch - a.pitch) as f64 * t).round() as i32;
    let mut was: std::collections::HashMap<(u32, u32), Transform> = std::collections::HashMap::with_capacity(a.dynamics.len());
    for (inst, &o) in a.dynamics.iter().zip(&a.owners) {
        was.entry((o, inst.mesh)).or_insert(inst.transform);
    }
    for (inst, &o) in f.dynamics.iter_mut().zip(&b.owners) {
        if let Some(p) = was.get(&(o, inst.mesh)) {
            inst.transform = lerp_transform(p, &inst.transform, t);
        }
    }
    Some(f)
}

/// Between two placements: the origin straight, the basis as a rotation (quaternions, the short way) when both
/// are rotations, else element by element.
fn lerp_transform(a: &Transform, b: &Transform, t: f64) -> Transform {
    let origin = [0, 1, 2].map(|i| a.origin[i] + (b.origin[i] - a.origin[i]) * t);
    let basis = match (quat_of(&a.basis), quat_of(&b.basis)) {
        (Some(p), Some(mut q)) => {
            if p.iter().zip(&q).map(|(x, y)| x * y).sum::<f64>() < 0.0 {
                q = q.map(|v| -v);
            }
            let r: [f64; 4] = std::array::from_fn(|k| p[k] + (q[k] - p[k]) * t);
            let len = r.iter().map(|v| v * v).sum::<f64>().sqrt();
            mat_of(r.map(|v| v / len))
        }
        _ => std::array::from_fn(|k| (a.basis[k] as f64 + (b.basis[k] as f64 - a.basis[k] as f64) * t) as f32),
    };
    Transform { basis, origin }
}

/// The unit quaternion (w, x, y, z) of a row-major rotation, None if `m` is not one.
fn quat_of(m: &[f32; 9]) -> Option<[f64; 4]> {
    let r = m.map(|v| v as f64);
    for i in 0..3 {
        for j in 0..3 {
            let d = (0..3).map(|k| r[i * 3 + k] * r[j * 3 + k]).sum::<f64>();
            if (d - if i == j { 1.0 } else { 0.0 }).abs() > 0.02 {
                return None;
            }
        }
    }
    let det = r[0] * (r[4] * r[8] - r[5] * r[7]) - r[1] * (r[3] * r[8] - r[5] * r[6]) + r[2] * (r[3] * r[7] - r[4] * r[6]);
    if det < 0.0 {
        return None;
    }
    let tr = r[0] + r[4] + r[8];
    let q = if tr > 0.0 {
        let s = (tr + 1.0).sqrt() * 2.0;
        [s / 4.0, (r[7] - r[5]) / s, (r[2] - r[6]) / s, (r[3] - r[1]) / s]
    } else if r[0] > r[4] && r[0] > r[8] {
        let s = (1.0 + r[0] - r[4] - r[8]).sqrt() * 2.0;
        [(r[7] - r[5]) / s, s / 4.0, (r[1] + r[3]) / s, (r[2] + r[6]) / s]
    } else if r[4] > r[8] {
        let s = (1.0 + r[4] - r[0] - r[8]).sqrt() * 2.0;
        [(r[2] - r[6]) / s, (r[1] + r[3]) / s, s / 4.0, (r[5] + r[7]) / s]
    } else {
        let s = (1.0 + r[8] - r[0] - r[4]).sqrt() * 2.0;
        [(r[3] - r[1]) / s, (r[2] + r[6]) / s, (r[5] + r[7]) / s, s / 4.0]
    };
    Some(q)
}

/// The row-major rotation of a unit quaternion (w, x, y, z).
fn mat_of(q: [f64; 4]) -> [f32; 9] {
    let [w, x, y, z] = q;
    [
        1.0 - 2.0 * (y * y + z * z),
        2.0 * (x * y - w * z),
        2.0 * (x * z + w * y),
        2.0 * (x * y + w * z),
        1.0 - 2.0 * (x * x + z * z),
        2.0 * (y * z - w * x),
        2.0 * (x * z - w * y),
        2.0 * (y * z + w * x),
        1.0 - 2.0 * (x * x + y * y),
    ]
    .map(|v| v as f32)
}

/// The eye of the engine's camera angles and position (as `frame_data`'s).
fn eye_of(cam: [i32; 6]) -> [f64; 3] {
    let c = cam.map(|v| v as f64);
    let r = rotation([c[0] + 1.0, c[1] + 1.0, c[2] + 1.0]);
    [0, 1, 2].map(|i| c[3 + i] + EYE * r[i][2])
}

/// The view of a frame: the engine's camera (its view matrix, camera +48h, is built from `7FFh - angle`, STARTH
/// `82c9d`, `8b66a`: the rotation of the angles plus one unit each, transposed), the eye `EYE` behind it, STARTH's
/// projection; the sky as `83ca8` draws it.
fn frame_data(a: &Addrs, fs: &FrameState, sky_tex: Option<u32>, dac: &[[u8; 3]; 256]) -> sr_scene::FrameData {
    use sr_scene::{Camera, FrameData, Projection, Sky, View};
    let c = fs.cam_f.unwrap_or(fs.cam.map(|v| v as f64));
    let r = rotation([c[0] + 1.0, c[1] + 1.0, c[2] + 1.0]);
    let pos = [0, 1, 2].map(|i| c[3 + i] + EYE * r[i][2]);
    let mut rot = [0f32; 9];
    for k in 0..3 {
        for i in 0..3 {
            rot[k * 3 + i] = -r[i][k] as f32;
        }
    }
    let k = a.stretch;
    let proj = Projection {
        center: [a.centre as f32, (fs.cy * k) as f32],
        scale: [a.focal as f32, (a.focal * k) as f32],
        near: EYE as f32,
        far: 60000.0,
    };
    let rgb = |i: u8| {
        let e = |v: u8| ((v as u32 & 63) << 2) | ((v as u32 & 63) >> 4);
        let d = dac[i as usize];
        (e(d[0]) << 16) | (e(d[1]) << 8) | e(d[2])
    };
    // 83ca8: horizon h = q14 / 128 + cy + 40 - 512 + 2; screen rows 0..n show sky rows |h| / 2 + y / 2
    let h = (fs.pitch as f64 / 128.0).trunc() + fs.cy + 40.0 - 510.0;
    let hh = fs.view_h as f64;
    let rows = if h < 0.0 { (512.0 + h).min(hh) } else { 512.0f64.min(hh - h) }.max(0.0);
    let t0 = (h.abs() / 2.0).floor();
    let s0 = ((2047 - fs.cam[1]) >> 1).rem_euclid(512) as f64;
    let sky = sky_tex.map(|t| Sky {
        texture: t,
        // the renderer takes s, t in 1/256 of the texture: the picture is 512 x 256
        s: [(s0 / 2.0) as f32, ((s0 + 320.0) / 2.0) as f32],
        t: [t0 as f32, (t0 + rows / 2.0) as f32],
        horizon: (rows * k) as f32,
        ground: Some(rgb(fs.ground)),
    });
    let view = View {
        camera: Camera { pos, rot, proj },
        viewport: [0.0, 0.0, a.width as f32, a.height as f32],
        mirror: false,
        clear: Some([0, 0, 0, 255]),
        fog: None,
        sky,
    };
    // the painted parts (decals) each a place of their own in the order, so the renderer draws them exactly in
    // submission order (no instanced runs across them)
    let dynamic_order = (0..fs.dynamics.len()).map(|i| (i >= fs.painted) as u8).collect();
    FrameData { views: vec![view], dynamics: fs.dynamics.clone(), dynamic_order, clock: fs.clock, ..Default::default() }
}

/// The rasteriser's dispatch loop (`843b0`, STARTH; ebx = the polygon's material word): under the native view
/// the polygons of type E0h (the shadows, drawn natively) are skipped.
fn poly_types(m: &mut Machine, f: &mut HookFrame, tramp: u32) -> HookResult {
    let Some(a) = addrs() else { return HookResult::Resume(tramp) };
    let mt = rd(m.img.link(a.models + 4));
    let w = f.ebx & !0xf;
    let ty = if mem::readable(mt + w, 16) { rd(mt + w) } else { u32::MAX };
    if ty == 0xe0 && with_native(|n| n.drawing) {
        // the loop's next polygon (`843cd`), this one's pointer consumed
        f.esi += 4;
        return HookResult::Resume(m.img.link(0x843cd));
    }
    HookResult::Resume(tramp)
}

/// The game stood still for `held`: its last steps as if that time had not passed, so that the in-between frames
/// go on from the same moment.
pub fn skip_time(held: std::time::Duration) {
    with_native(|n| move_steps(&mut n.history, held));
}

fn move_steps(history: &mut std::collections::VecDeque<(u8, FrameState)>, held: std::time::Duration) {
    for (_, f) in history.iter_mut() {
        f.at += held;
    }
}

/// The time of the game's next step (60 fps: the ticks it is given end then): its world's time.
pub fn set_step_at(at: std::time::Instant) {
    *STEP_AT.lock().unwrap() = Some(at);
}

static STEP_AT: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

/// The native view is drawing the race (the world drawn in the last few frames): the 60 fps setting's
/// in-between frames apply.
pub fn smooth_active() -> bool {
    let now = crate::vga::frames_shown();
    NATIVE.lock().unwrap().as_ref().is_some_and(|n| n.on && n.last_world.is_some_and(|l| now.wrapping_sub(l) <= 2))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn step(tag: u8, at: Instant, x: i32) -> (u8, FrameState) {
        let cam = [0, 0, 0, x, 0, 0];
        (tag, FrameState { dynamics: Vec::new(), owners: Vec::new(), at, painted: 0, clock: 0, cam, cam_f: None, cy: 0.0, view_h: 0, ground: 0, pitch: 0 })
    }

    /// The settings open for 5 s: the same view all the time, however often it is drawn, and on from there.
    #[test]
    fn in_between_frames_stand_still_with_the_game() {
        let ms = Duration::from_millis;
        let t = Instant::now();
        let mut h: std::collections::VecDeque<_> = [step(1, t, 0), step(2, t + ms(40), 400)].into();
        let x = |h: &_, at, lag: &mut f64, still| in_between(h, 2, at, lag, still).map(|f| f.cam_f.unwrap()[3]);
        let mut lag = 0.040;
        let shown = x(&h, t + ms(60), &mut lag, false).unwrap();
        assert!((150.0..250.0).contains(&shown), "half way: {shown}");
        for _ in 0..300 {
            assert_eq!(x(&h, t + ms(60), &mut lag, true), Some(shown));
        }
        let held = ms(5000);
        move_steps(&mut h, held);
        // the next step, on the game's clock moved on by the same time, and a frame 10 ms after the last
        h.push_back(step(3, t + held + ms(80), 800));
        let next = in_between(&h, 3, t + held + ms(80), &mut lag, false).unwrap().cam_f.unwrap()[3];
        assert!((shown..shown + 250.0).contains(&next), "on from {shown}: {next}");
    }
}

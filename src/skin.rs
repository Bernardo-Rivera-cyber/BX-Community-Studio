//! Vista 3D de la skin: un trazado de rayos pequeño sobre cajas, sin GPU.

use slint::{Rgba8Pixel, SharedPixelBuffer};

pub const WIDTH: u32 = 260;
pub const HEIGHT: u32 = 370;

pub struct Skin {
    pixels: Vec<u8>,
    legacy: bool,
    slim: bool,
}

pub fn download(url: &str, slim: bool) -> Result<Skin, String> {
    let url = url.replacen("http://", "https://", 1);
    if !url.starts_with("https://textures.minecraft.net/") {
        return Err("La URL de la skin no pertenece a Minecraft.".to_owned());
    }
    let mut response = ureq::get(&url)
        .call()
        .map_err(|error| format!("No se pudo descargar la skin: {error}"))?;
    let bytes = response
        .body_mut()
        .with_config()
        .limit(1024 * 1024)
        .read_to_vec()
        .map_err(|error| format!("No se pudo leer la skin: {error}"))?;
    decode(&bytes, slim)
}

fn decode(bytes: &[u8], slim: bool) -> Result<Skin, String> {
    let fail = |error: png::DecodingError| format!("La skin no es un PNG válido: {error}");
    let mut decoder = png::Decoder::new(bytes);
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().map_err(fail)?;
    let (width, height) = (reader.info().width, reader.info().height);
    if width != 64 || !matches!(height, 32 | 64) {
        return Err("La skin tiene un tamaño no compatible.".to_owned());
    }
    let mut buffer = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buffer).map_err(fail)?;
    let data = &buffer[..info.buffer_size()];
    let pixels = match info.color_type {
        png::ColorType::Rgba => data.to_vec(),
        png::ColorType::Rgb => data.chunks(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        png::ColorType::Grayscale => data.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::GrayscaleAlpha => {
            data.chunks(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect()
        }
        png::ColorType::Indexed => return Err("Formato de skin no compatible.".to_owned()),
    };
    Ok(Skin {
        pixels,
        legacy: height == 32,
        slim,
    })
}

/// Rostro (cabeza + capa del sombrero) para el avatar del perfil.
pub fn face(skin: &Skin) -> SharedPixelBuffer<Rgba8Pixel> {
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(8, 8);
    for (index, pixel) in buffer.make_mut_slice().iter_mut().enumerate() {
        let (x, y) = (index % 8, index / 8 + 8);
        let base = (y * 64 + x + 8) * 4;
        let hat = (y * 64 + x + 40) * 4;
        let source = if !skin.legacy && skin.pixels[hat + 3] > 127 { hat } else { base };
        let c = &skin.pixels[source..source + 3];
        *pixel = Rgba8Pixel { r: c[0], g: c[1], b: c[2], a: 255 };
    }
    buffer
}

struct Part {
    center: [f32; 3],
    size: [f32; 3],
    pivot_y: f32,
    swing: f32,
    uv: (f32, f32),
    inflate: f32,
    overlay: bool,
}

fn parts(skin: &Skin, time: f32) -> Vec<Part> {
    let arm = if skin.slim { 3.0 } else { 4.0 };
    let swing = (time * 3.0).sin() * 0.35;
    let legacy = skin.legacy;
    // centro, tamaño, altura del pivote, balanceo, uv base, uv de la capa exterior
    let limbs = [
        ([0.0, 28.0], [8.0, 8.0, 8.0], 24.0, 0.0, (0.0, 0.0), (32.0, 0.0)),
        ([0.0, 18.0], [8.0, 12.0, 4.0], 24.0, 0.0, (16.0, 16.0), (16.0, 32.0)),
        ([-4.0 - arm / 2.0, 18.0], [arm, 12.0, 4.0], 22.0, swing, (40.0, 16.0), (40.0, 32.0)),
        (
            [4.0 + arm / 2.0, 18.0],
            [arm, 12.0, 4.0],
            22.0,
            -swing,
            if legacy { (40.0, 16.0) } else { (32.0, 48.0) },
            (48.0, 48.0),
        ),
        ([-2.0, 6.0], [4.0, 12.0, 4.0], 12.0, -swing, (0.0, 16.0), (0.0, 32.0)),
        (
            [2.0, 6.0],
            [4.0, 12.0, 4.0],
            12.0,
            swing,
            if legacy { (0.0, 16.0) } else { (16.0, 48.0) },
            (0.0, 48.0),
        ),
    ];
    // En skins 64x32 un sombrero totalmente opaco es relleno, no una capa.
    let solid_hat = legacy
        && (0..16).all(|y| (32..64).all(|x| skin.pixels[(y * 64 + x) * 4 + 3] == 255));

    let mut parts = Vec::with_capacity(12);
    for (index, (center, size, pivot_y, swing, base, outer)) in limbs.into_iter().enumerate() {
        let part = |uv, inflate, overlay| Part {
            center: [center[0], center[1], 0.0],
            size,
            pivot_y,
            swing,
            uv,
            inflate,
            overlay,
        };
        parts.push(part(base, 0.0, false));
        if (!legacy || index == 0) && !solid_hat {
            parts.push(part(outer, if index == 0 { 0.5 } else { 0.25 }, true));
        }
    }
    parts
}

/// Gira el plano formado por dos ejes.
fn rotate(a: f32, b: f32, angle: f32) -> (f32, f32) {
    let (sin, cos) = angle.sin_cos();
    (a * cos - b * sin, a * sin + b * cos)
}

fn to_model(mut v: [f32; 3], yaw: f32) -> [f32; 3] {
    (v[1], v[2]) = rotate(v[1], v[2], -0.18);
    (v[2], v[0]) = rotate(v[2], v[0], -yaw);
    v
}

pub fn render(skin: &Skin, yaw: f32, time: f32) -> SharedPixelBuffer<Rgba8Pixel> {
    let parts = parts(skin, time);
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(WIDTH, HEIGHT);
    let scale = HEIGHT as f32 / 37.0;
    let direction = to_model([0.0, 0.0, -1.0], yaw);

    for (index, pixel) in buffer.make_mut_slice().iter_mut().enumerate() {
        let x = (index as u32 % WIDTH) as f32 + 0.5 - WIDTH as f32 / 2.0;
        let y = HEIGHT as f32 / 2.0 - (index as u32 / WIDTH) as f32 - 0.5;
        let mut origin = to_model([x / scale, y / scale, 60.0], yaw);
        origin[1] += 16.0;

        let mut nearest = f32::MAX;
        for part in &parts {
            let mut o = [
                origin[0] - part.center[0],
                origin[1] - part.pivot_y,
                origin[2],
            ];
            let mut d = direction;
            (o[1], o[2]) = rotate(o[1], o[2], -part.swing);
            (d[1], d[2]) = rotate(d[1], d[2], -part.swing);
            o[1] += part.pivot_y - part.center[1];

            let mut enter = (f32::MIN, 0);
            let mut exit = (f32::MAX, 0);
            for axis in 0..3 {
                let half = part.size[axis] / 2.0 + part.inflate;
                let inverse = 1.0 / d[axis];
                let (mut a, mut b) = ((-half - o[axis]) * inverse, (half - o[axis]) * inverse);
                if a > b {
                    std::mem::swap(&mut a, &mut b);
                }
                if a > enter.0 {
                    enter = (a, axis);
                }
                if b < exit.0 {
                    exit = (b, axis);
                }
            }
            if enter.0 > exit.0 {
                continue;
            }
            // Se prueba la cara cercana y, si es transparente, la del fondo.
            for ((t, axis), side) in [(enter, -1.0), (exit, 1.0)] {
                if t >= nearest {
                    break;
                }
                let sign = side * d[axis].signum();
                let local = |i: usize| {
                    let half = part.size[i] / 2.0 + part.inflate;
                    ((o[i] + d[i] * t + half) / (half * 2.0)).clamp(0.0, 0.999)
                };
                let (fx, fy, fz) = (local(0), 0.999 - local(1), local(2));
                let [w, h, depth] = part.size;
                let (u, v) = part.uv;
                let (face_u, face_v, face_w, face_h, s, r, light) = match (axis, sign > 0.0) {
                    (2, true) => (u + depth, v + depth, w, h, fx, fy, 1.0),
                    (2, false) => (u + depth * 2.0 + w, v + depth, w, h, 0.999 - fx, fy, 0.72),
                    (0, false) => (u, v + depth, depth, h, fz, fy, 0.82),
                    (0, true) => (u + depth + w, v + depth, depth, h, 0.999 - fz, fy, 0.82),
                    (_, true) => (u + depth, v, w, depth, fx, fz, 1.0),
                    (_, false) => (u + depth + w, v, w, depth, fx, fz, 0.6),
                };
                let tx = (face_u + s * face_w) as usize;
                let ty = (face_v + r * face_h) as usize;
                let offset = (ty * 64 + tx) * 4;
                let Some(color) = skin.pixels.get(offset..offset + 4) else {
                    continue;
                };
                if part.overlay && color[3] < 128 {
                    continue;
                }
                let shade = |c: u8| (f32::from(c) * light) as u8;
                *pixel = Rgba8Pixel {
                    r: shade(color[0]),
                    g: shade(color[1]),
                    b: shade(color[2]),
                    a: 255,
                };
                nearest = t;
                break;
            }
        }
    }
    buffer
}

//! OpenGL drawing of meshed sections and entities, inside egui's paint
//! callback.

use std::{collections::HashMap, sync::Arc};

use bytemuck::{Pod, Zeroable};
use eframe::glow::{self, HasContext};
use glam::{Mat4, Vec3};

use super::{
    blocks::BlockTable,
    clouds::{CloudMesh, CloudVertex},
    mesh::{SectionMesh, Vertex},
    sky::{Sky, SkyTextures, Skybox},
};

/// Everything one frame needs.
pub struct FrameParams {
    /// Projection × view, camera at the origin.
    pub view_proj: Mat4,
    /// The same view with a far plane for the sky.
    pub sky_view_proj: Mat4,
    /// Camera position (world).
    pub camera: [f64; 3],
    /// Visible sections, nearest first.
    pub sections: Vec<[i32; 3]>,
    pub sky: Sky,
    /// Use light levels (false: everything fully lit, as with fullbright).
    pub lit: bool,
    /// Entities and other dynamic geometry, camera-relative.
    pub dynamic: Vec<Vertex>,
    pub dynamic_indices: Vec<u32>,
    pub clouds: Option<CloudDraw>,
}

/// Where to draw the cloud mesh last queued with [`Renderer::queue_clouds`].
#[derive(Clone, Copy, Debug)]
pub struct CloudDraw {
    /// The mesh origin relative to the camera.
    pub offset: [f32; 3],
    pub color: [f32; 4],
    /// Clouds fade out by this distance.
    pub fade_end: f32,
}

struct GpuSection {
    vao: glow::VertexArray,
    vbo: glow::Buffer,
    ebo: glow::Buffer,
    /// (first index, index count) per layer.
    ranges: [(i32, i32); 3],
    origin: [i32; 3],
}

struct Gl {
    program: glow::Program,
    u_view_proj: Option<glow::UniformLocation>,
    u_offset: Option<glow::UniformLocation>,
    u_tex: Option<glow::UniformLocation>,
    u_fog: Option<glow::UniformLocation>,
    u_fog_dist: Option<glow::UniformLocation>,
    u_cutoff: Option<glow::UniformLocation>,
    u_lit: Option<glow::UniformLocation>,
    u_sky_factor: Option<glow::UniformLocation>,
    u_sky_light: Option<glow::UniformLocation>,
    u_ambient: Option<glow::UniformLocation>,
    texture: Option<glow::Texture>,
    texture_table: usize,
    max_layers: i32,
    sections: HashMap<[i32; 3], GpuSection>,
    dyn_vao: glow::VertexArray,
    dyn_vbo: glow::Buffer,
    dyn_ebo: glow::Buffer,
    sky: SkyGl,
    clouds: CloudGl,
}

/// The sky: a fullscreen gradient pass and textured sky geometry.
struct SkyGl {
    background: glow::Program,
    bg_inv: Option<glow::UniformLocation>,
    bg_sky: Option<glow::UniformLocation>,
    bg_fog: Option<glow::UniformLocation>,
    bg_sky_end: Option<glow::UniformLocation>,
    bg_mode: Option<glow::UniformLocation>,
    /// Bound for the fullscreen triangle (core profiles need one).
    empty_vao: glow::VertexArray,
    geometry: glow::Program,
    geo_mvp: Option<glow::UniformLocation>,
    geo_tex: Option<glow::UniformLocation>,
    geo_color: Option<glow::UniformLocation>,
    sun: SkyMesh,
    moon: SkyMesh,
    stars: SkyMesh,
    sunrise: SkyMesh,
    end_sky: SkyMesh,
    white: glow::Texture,
    sun_tex: Option<glow::Texture>,
    moon_tex: Vec<glow::Texture>,
    end_tex: Option<glow::Texture>,
}

struct SkyMesh {
    vao: glow::VertexArray,
    vbo: glow::Buffer,
    ebo: glow::Buffer,
    count: i32,
}

struct CloudGl {
    program: glow::Program,
    u_view_proj: Option<glow::UniformLocation>,
    u_offset: Option<glow::UniformLocation>,
    u_color: Option<glow::UniformLocation>,
    u_fade: Option<glow::UniformLocation>,
    vao: glow::VertexArray,
    vbo: glow::Buffer,
    ebo: glow::Buffer,
    count: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
struct SkyVertex {
    pos: [f32; 3],
    uv: [f32; 2],
    color: [u8; 4],
}

/// GPU state plus work queued by the UI for the next paint.
#[derive(Default)]
pub struct Renderer {
    gl: Option<Gl>,
    /// Why the renderer can't run (shown in the UI).
    pub error: Option<String>,
    uploads: Vec<SectionMesh>,
    removals: Vec<[i32; 3]>,
    clear: bool,
    table: Option<Arc<BlockTable>>,
    clouds: Option<CloudMesh>,
}

impl Renderer {
    pub fn queue_upload(&mut self, mesh: SectionMesh) {
        self.uploads.retain(|m| m.origin != mesh.origin);
        self.uploads.push(mesh);
    }

    pub fn queue_remove(&mut self, section: [i32; 3]) {
        self.removals.push(section);
    }

    /// Drop every section (another bot or world).
    pub fn queue_clear(&mut self) {
        self.uploads.clear();
        self.removals.clear();
        self.clear = true;
    }

    pub fn set_table(&mut self, table: Arc<BlockTable>) {
        self.table = Some(table);
    }

    /// Replace the cloud mesh.
    pub fn queue_clouds(&mut self, mesh: CloudMesh) {
        self.clouds = Some(mesh);
    }

    pub fn uploaded_sections(&self) -> usize {
        self.gl.as_ref().map(|g| g.sections.len()).unwrap_or(0)
    }

    /// Draw. Must be called from egui's paint callback.
    pub fn paint(
        &mut self,
        gl: &glow::Context,
        version: egui_glow_version::Version,
        frame: &FrameParams,
    ) {
        if self.error.is_some() {
            return;
        }
        if self.gl.is_none() {
            match unsafe { Gl::new(gl, version) } {
                Ok(state) => self.gl = Some(state),
                Err(e) => {
                    tracing::error!("3D view unavailable: {e}");
                    self.error = Some(e);
                    return;
                }
            }
        }
        let Some(state) = self.gl.as_mut() else {
            return;
        };
        unsafe {
            if self.clear {
                self.clear = false;
                for (_, s) in state.sections.drain() {
                    s.delete(gl);
                }
            }
            for r in self.removals.drain(..) {
                if let Some(s) = state.sections.remove(&r) {
                    s.delete(gl);
                }
            }
            // section keys are in section coordinates
            for mesh in self.uploads.drain(..) {
                let key = [
                    mesh.origin[0] >> 4,
                    mesh.origin[1] >> 4,
                    mesh.origin[2] >> 4,
                ];
                if let Some(old) = state.sections.remove(&key) {
                    old.delete(gl);
                }
                if !mesh.is_empty() {
                    let s = GpuSection::upload(gl, &mesh);
                    state.sections.insert(key, s);
                }
            }
            if let Some(table) = &self.table {
                let id = Arc::as_ptr(table) as usize;
                if state.texture_table != id {
                    state.upload_textures(gl, table);
                    state.sky.upload_textures(gl, &table.sky);
                    state.texture_table = id;
                }
            }
            if let Some(mesh) = self.clouds.take() {
                state.clouds.upload(gl, &mesh);
            }
            state.draw(gl, frame);
        }
    }

    /// Free GPU memory (when the app closes).
    pub fn destroy(&mut self, gl: &glow::Context) {
        if let Some(state) = self.gl.take() {
            unsafe { state.delete(gl) };
        }
    }
}

/// Which GLSL dialect to write shaders in.
pub mod egui_glow_version {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Version {
        Desktop,
        Es3,
        Unsupported,
    }

    pub fn detect(gl: &eframe::glow::Context) -> Version {
        use eframe::glow::HasContext;
        let s = unsafe { gl.get_parameter_string(eframe::glow::SHADING_LANGUAGE_VERSION) };
        let es = s.contains(" ES ");
        let num: String = s
            .chars()
            .skip_while(|c| !c.is_ascii_digit())
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect();
        let mut parts = num.split('.');
        let major: u32 = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
        let minor: u32 = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
        let v = major * 100 + minor;
        if es {
            if v >= 300 {
                Version::Es3
            } else {
                Version::Unsupported
            }
        } else if v >= 140 {
            Version::Desktop
        } else {
            Version::Unsupported
        }
    }
}

use egui_glow_version::Version;

const VERTEX: &str = r#"
in vec3 a_pos;
in vec2 a_uv;
in float a_tex;
in vec4 a_color;
in vec4 a_light;
uniform mat4 u_view_proj;
uniform vec3 u_offset;
out vec2 v_uv;
out float v_tex;
out vec4 v_color;
out vec4 v_light;
out vec3 v_rel;
void main() {
    vec3 p = a_pos + u_offset;
    v_rel = p;
    v_uv = a_uv;
    v_tex = a_tex;
    v_color = a_color;
    v_light = a_light;
    gl_Position = u_view_proj * vec4(p, 1.0);
}
"#;

/// Vanilla 1.21.11's lightmap (`lightmap.fsh`, default brightness) and
/// fog (`fog.glsl`).
const FRAGMENT: &str = r#"
uniform sampler2DArray u_tex;
uniform vec3 u_fog;
// environmental start/end (spherical), render distance start/end (cylindrical)
uniform vec4 u_fog_dist;
uniform float u_cutoff;
uniform float u_lit;
uniform float u_sky_factor;
uniform vec3 u_sky_light;
uniform float u_ambient;
in vec2 v_uv;
in float v_tex;
in vec4 v_color;
in vec4 v_light;
in vec3 v_rel;
out vec4 out_color;
float brightness(float level) {
    return level / (4.0 - 3.0 * level);
}
float linear_fog(float d, float start, float end) {
    if (d <= start) return 0.0;
    if (d >= end) return 1.0;
    return (d - start) / (end - start);
}
vec3 lightmap(float sky_level, float block_level) {
    float b = brightness(block_level) * 1.5;
    float s = brightness(sky_level) * u_sky_factor;
    vec3 c = vec3(b, b * ((b * 0.6 + 0.4) * 0.6 + 0.4), b * (b * b * 0.6 + 0.4));
    c = mix(c, vec3(1.0), u_ambient);
    c += u_sky_light * s;
    c = mix(c, vec3(0.75), 0.04);
    c = clamp(c, 0.0, 1.0);
    float m = max(max(c.r, c.g), c.b);
    if (m > 0.0) {
        float inv = 1.0 - m;
        vec3 lifted = c * ((1.0 - inv * inv * inv * inv) / m);
        c = mix(c, lifted, 0.5);
    }
    return mix(c, vec3(0.75), 0.04);
}
void main() {
    vec4 t = texture(u_tex, vec3(v_uv, v_tex));
    if (t.a < u_cutoff) discard;
    vec3 light = mix(vec3(1.0), lightmap(v_light.x, v_light.y), u_lit);
    vec3 c = t.rgb * v_color.rgb * light * v_light.z;
    float sph = length(v_rel);
    float cyl = max(length(v_rel.xz), abs(v_rel.y));
    float fog = max(linear_fog(sph, u_fog_dist.x, u_fog_dist.y),
                    linear_fog(cyl, u_fog_dist.z, u_fog_dist.w));
    out_color = vec4(mix(c, u_fog, fog), t.a * v_color.a);
}
"#;

/// A fullscreen triangle.
const SKY_VERTEX: &str = r#"
out vec2 v_ndc;
void main() {
    vec2 p = vec2(gl_VertexID == 1 ? 3.0 : -1.0, gl_VertexID == 2 ? 3.0 : -1.0);
    v_ndc = p;
    gl_Position = vec4(p, 0.0, 1.0);
}
"#;

/// Vanilla's sky disc (16 blocks above the camera, 512 across, fogged over
/// the sky distance) and the dark disc below the horizon, worked out per
/// pixel from the view ray.
const SKY_FRAGMENT: &str = r#"
uniform mat4 u_inv;
uniform vec3 u_sky;
uniform vec3 u_fog;
uniform float u_sky_end;
uniform float u_mode;
in vec2 v_ndc;
out vec4 out_color;
float linear_fog(float d, float start, float end) {
    if (d <= start) return 0.0;
    if (d >= end) return 1.0;
    return (d - start) / (end - start);
}
void main() {
    vec4 a = u_inv * vec4(v_ndc, -1.0, 1.0);
    vec4 b = u_inv * vec4(v_ndc, 1.0, 1.0);
    vec3 d = normalize(b.xyz / b.w - a.xyz / a.w);
    bool dark = u_mode > 0.5;
    float k = (dark ? -4.0 : 16.0) / d.y;
    float r = k * length(d.xz) / 512.0;
    if (!(k > 0.0) || r > 1.0) {
        if (dark) discard;
        out_color = vec4(u_fog, 1.0);
        return;
    }
    // the disc's fog distances, as interpolated from its vertices
    float sph = 16.0 + (512.25 - 16.0) * r;
    float cyl = 16.0 + (512.0 - 16.0) * r;
    float f = max(linear_fog(sph, 0.0, u_sky_end), cyl > u_sky_end ? 1.0 : 0.0);
    out_color = vec4(mix(dark ? vec3(0.0) : u_sky, u_fog, f), 1.0);
}
"#;

/// Sun, moon, stars, the sunrise glow and the End sky.
const GEO_VERTEX: &str = r#"
in vec3 a_pos;
in vec2 a_uv;
in vec4 a_color;
uniform mat4 u_mvp;
out vec2 v_uv;
out vec4 v_color;
void main() {
    v_uv = a_uv;
    v_color = a_color;
    gl_Position = u_mvp * vec4(a_pos, 1.0);
}
"#;

const GEO_FRAGMENT: &str = r#"
uniform sampler2D u_tex;
uniform vec4 u_color;
in vec2 v_uv;
in vec4 v_color;
out vec4 out_color;
void main() {
    vec4 c = texture(u_tex, v_uv) * v_color;
    if (c.a == 0.0) discard;
    out_color = c * u_color;
}
"#;

/// `rendertype_clouds`: shaded faces that fade out with distance.
const CLOUD_VERTEX: &str = r#"
in vec3 a_pos;
in float a_shade;
uniform mat4 u_view_proj;
uniform vec3 u_offset;
out float v_shade;
out vec3 v_rel;
void main() {
    vec3 p = a_pos + u_offset;
    v_rel = p;
    v_shade = a_shade;
    gl_Position = u_view_proj * vec4(p, 1.0);
}
"#;

const CLOUD_FRAGMENT: &str = r#"
uniform vec4 u_color;
uniform float u_fade;
in float v_shade;
in vec3 v_rel;
out vec4 out_color;
void main() {
    float f = clamp(length(v_rel) / u_fade, 0.0, 1.0);
    out_color = vec4(u_color.rgb * v_shade, u_color.a * (1.0 - f));
}
"#;

fn header(version: Version, fragment: bool) -> &'static str {
    match (version, fragment) {
        (Version::Es3, false) => "#version 300 es\nprecision highp float;\n",
        (Version::Es3, true) => {
            "#version 300 es\nprecision highp float;\nprecision highp sampler2DArray;\n"
        }
        _ => "#version 140\n",
    }
}

const STRIDE: i32 = std::mem::size_of::<Vertex>() as i32;

unsafe fn setup_attributes(gl: &glow::Context) {
    unsafe {
        gl.enable_vertex_attrib_array(0);
        gl.vertex_attrib_pointer_f32(0, 3, glow::FLOAT, false, STRIDE, 0);
        gl.enable_vertex_attrib_array(1);
        gl.vertex_attrib_pointer_f32(1, 2, glow::FLOAT, false, STRIDE, 12);
        gl.enable_vertex_attrib_array(2);
        gl.vertex_attrib_pointer_f32(2, 1, glow::FLOAT, false, STRIDE, 20);
        gl.enable_vertex_attrib_array(3);
        gl.vertex_attrib_pointer_f32(3, 4, glow::UNSIGNED_BYTE, true, STRIDE, 24);
        gl.enable_vertex_attrib_array(4);
        gl.vertex_attrib_pointer_f32(4, 4, glow::UNSIGNED_BYTE, true, STRIDE, 28);
    }
}

impl GpuSection {
    unsafe fn upload(gl: &glow::Context, mesh: &SectionMesh) -> GpuSection {
        unsafe {
            let mut vertices: Vec<Vertex> = Vec::new();
            let mut indices: Vec<u32> = Vec::new();
            let mut ranges = [(0, 0); 3];
            for (i, layer) in mesh.layers.iter().enumerate() {
                let base = vertices.len() as u32;
                let first = indices.len() as i32;
                vertices.extend_from_slice(&layer.vertices);
                indices.extend(layer.indices.iter().map(|ix| ix + base));
                ranges[i] = (first, layer.indices.len() as i32);
            }
            let vao = gl.create_vertex_array().expect("vertex array");
            gl.bind_vertex_array(Some(vao));
            let vbo = gl.create_buffer().expect("buffer");
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
            gl.buffer_data_u8_slice(
                glow::ARRAY_BUFFER,
                bytemuck::cast_slice(&vertices),
                glow::STATIC_DRAW,
            );
            let ebo = gl.create_buffer().expect("buffer");
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(ebo));
            gl.buffer_data_u8_slice(
                glow::ELEMENT_ARRAY_BUFFER,
                bytemuck::cast_slice(&indices),
                glow::STATIC_DRAW,
            );
            setup_attributes(gl);
            gl.bind_vertex_array(None);
            GpuSection {
                vao,
                vbo,
                ebo,
                ranges,
                origin: mesh.origin,
            }
        }
    }

    unsafe fn delete(self, gl: &glow::Context) {
        unsafe {
            gl.delete_vertex_array(self.vao);
            gl.delete_buffer(self.vbo);
            gl.delete_buffer(self.ebo);
        }
    }
}

/// Compile and link a shader program.
unsafe fn compile(
    gl: &glow::Context,
    version: Version,
    vertex: &str,
    fragment: &str,
    attributes: &[&str],
) -> Result<glow::Program, String> {
    unsafe {
        let program = gl.create_program()?;
        let mut shaders = Vec::new();
        for (kind, src, frag) in [
            (glow::VERTEX_SHADER, vertex, false),
            (glow::FRAGMENT_SHADER, fragment, true),
        ] {
            let shader = gl.create_shader(kind)?;
            gl.shader_source(shader, &format!("{}{}", header(version, frag), src));
            gl.compile_shader(shader);
            if !gl.get_shader_compile_status(shader) {
                return Err(format!("shader error: {}", gl.get_shader_info_log(shader)));
            }
            gl.attach_shader(program, shader);
            shaders.push(shader);
        }
        for (i, name) in attributes.iter().enumerate() {
            gl.bind_attrib_location(program, i as u32, name);
        }
        gl.link_program(program);
        if !gl.get_program_link_status(program) {
            return Err(format!(
                "shader error: {}",
                gl.get_program_info_log(program)
            ));
        }
        for s in shaders {
            gl.detach_shader(program, s);
            gl.delete_shader(s);
        }
        Ok(program)
    }
}

/// An RGBA texture for the sky.
unsafe fn upload_image(
    gl: &glow::Context,
    img: &image::RgbaImage,
    repeat: bool,
) -> Option<glow::Texture> {
    unsafe {
        let tex = gl.create_texture().ok()?;
        gl.bind_texture(glow::TEXTURE_2D, Some(tex));
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::RGBA8 as i32,
            img.width() as i32,
            img.height() as i32,
            0,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelUnpackData::Slice(Some(img.as_raw())),
        );
        let wrap = if repeat {
            glow::REPEAT
        } else {
            glow::CLAMP_TO_EDGE
        } as i32;
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_MIN_FILTER,
            glow::NEAREST as i32,
        );
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_MAG_FILTER,
            glow::NEAREST as i32,
        );
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, wrap);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, wrap);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAX_LEVEL, 0);
        gl.bind_texture(glow::TEXTURE_2D, None);
        Some(tex)
    }
}

impl SkyMesh {
    unsafe fn new(
        gl: &glow::Context,
        vertices: &[SkyVertex],
        indices: &[u32],
    ) -> Result<SkyMesh, String> {
        unsafe {
            let vao = gl.create_vertex_array()?;
            let vbo = gl.create_buffer()?;
            let ebo = gl.create_buffer()?;
            gl.bind_vertex_array(Some(vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
            gl.buffer_data_u8_slice(
                glow::ARRAY_BUFFER,
                bytemuck::cast_slice(vertices),
                glow::STATIC_DRAW,
            );
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(ebo));
            gl.buffer_data_u8_slice(
                glow::ELEMENT_ARRAY_BUFFER,
                bytemuck::cast_slice(indices),
                glow::STATIC_DRAW,
            );
            let stride = std::mem::size_of::<SkyVertex>() as i32;
            gl.enable_vertex_attrib_array(0);
            gl.vertex_attrib_pointer_f32(0, 3, glow::FLOAT, false, stride, 0);
            gl.enable_vertex_attrib_array(1);
            gl.vertex_attrib_pointer_f32(1, 2, glow::FLOAT, false, stride, 12);
            gl.enable_vertex_attrib_array(2);
            gl.vertex_attrib_pointer_f32(2, 4, glow::UNSIGNED_BYTE, true, stride, 20);
            gl.bind_vertex_array(None);
            Ok(SkyMesh {
                vao,
                vbo,
                ebo,
                count: indices.len() as i32,
            })
        }
    }

    unsafe fn draw(&self, gl: &glow::Context) {
        unsafe {
            gl.bind_vertex_array(Some(self.vao));
            gl.draw_elements(glow::TRIANGLES, self.count, glow::UNSIGNED_INT, 0);
        }
    }

    unsafe fn delete(&self, gl: &glow::Context) {
        unsafe {
            gl.delete_vertex_array(self.vao);
            gl.delete_buffer(self.vbo);
            gl.delete_buffer(self.ebo);
        }
    }
}

fn quad_indices(quads: usize) -> Vec<u32> {
    (0..quads as u32)
        .flat_map(|q| {
            let b = q * 4;
            [b, b + 1, b + 2, b, b + 2, b + 3]
        })
        .collect()
}

fn sky_vertex(pos: [f32; 3], uv: [f32; 2], color: [u8; 4]) -> SkyVertex {
    SkyVertex { pos, uv, color }
}

/// The sky's models, as `SkyRenderer` builds them.
mod sky_models {
    use super::{SkyVertex, sky_vertex};
    use glam::{Mat4, Vec3};

    const WHITE: [u8; 4] = [255; 4];

    /// A unit quad in the y = 0 plane (scaled and moved by the model matrix).
    pub fn sun() -> Vec<SkyVertex> {
        vec![
            sky_vertex([-1.0, 0.0, -1.0], [0.0, 0.0], WHITE),
            sky_vertex([1.0, 0.0, -1.0], [1.0, 0.0], WHITE),
            sky_vertex([1.0, 0.0, 1.0], [1.0, 1.0], WHITE),
            sky_vertex([-1.0, 0.0, 1.0], [0.0, 1.0], WHITE),
        ]
    }

    /// The moon's texture is mapped the other way round.
    pub fn moon() -> Vec<SkyVertex> {
        vec![
            sky_vertex([-1.0, 0.0, -1.0], [1.0, 1.0], WHITE),
            sky_vertex([1.0, 0.0, -1.0], [0.0, 1.0], WHITE),
            sky_vertex([1.0, 0.0, 1.0], [0.0, 0.0], WHITE),
            sky_vertex([-1.0, 0.0, 1.0], [1.0, 0.0], WHITE),
        ]
    }

    pub fn stars() -> Vec<SkyVertex> {
        crate::view::sky::star_quads()
            .into_iter()
            .flat_map(|q| q.map(|p| sky_vertex(p.to_array(), [0.0, 0.0], WHITE)))
            .collect()
    }

    /// `buildSunriseFan`: opaque in the middle, clear at the rim.
    pub fn sunrise() -> (Vec<SkyVertex>, Vec<u32>) {
        let mut v = vec![sky_vertex([0.0, 100.0, 0.0], [0.0, 0.0], WHITE)];
        for i in 0..=16 {
            let a = i as f32 * std::f32::consts::TAU / 16.0;
            let (s, c) = a.sin_cos();
            v.push(sky_vertex(
                [s * 120.0, c * 120.0, -c * 40.0],
                [0.0, 0.0],
                [255, 255, 255, 0],
            ));
        }
        let idx = (1..17u32).flat_map(|i| [0, i, i + 1]).collect();
        (v, idx)
    }

    /// `buildEndSky`: a box of six tiled faces.
    pub fn end_sky() -> Vec<SkyVertex> {
        let color = [0x28, 0x28, 0x28, 255];
        let mut out = Vec::with_capacity(24);
        for face in 0..6 {
            let m = match face {
                1 => Mat4::from_rotation_x(std::f32::consts::FRAC_PI_2),
                2 => Mat4::from_rotation_x(-std::f32::consts::FRAC_PI_2),
                3 => Mat4::from_rotation_x(std::f32::consts::PI),
                4 => Mat4::from_rotation_z(std::f32::consts::FRAC_PI_2),
                5 => Mat4::from_rotation_z(-std::f32::consts::FRAC_PI_2),
                _ => Mat4::IDENTITY,
            };
            for (p, uv) in [
                ([-100.0, -100.0, -100.0], [0.0, 0.0]),
                ([-100.0, -100.0, 100.0], [0.0, 16.0]),
                ([100.0, -100.0, 100.0], [16.0, 16.0]),
                ([100.0, -100.0, -100.0], [16.0, 0.0]),
            ] {
                let p = m.transform_point3(Vec3::from(p));
                out.push(sky_vertex(p.to_array(), uv, color));
            }
        }
        out
    }
}

impl SkyGl {
    unsafe fn new(gl: &glow::Context, version: Version) -> Result<SkyGl, String> {
        unsafe {
            let background = compile(gl, version, SKY_VERTEX, SKY_FRAGMENT, &[])?;
            let geometry = compile(
                gl,
                version,
                GEO_VERTEX,
                GEO_FRAGMENT,
                &["a_pos", "a_uv", "a_color"],
            )?;
            let b = |name: &str| gl.get_uniform_location(background, name);
            let g = |name: &str| gl.get_uniform_location(geometry, name);
            let sun = SkyMesh::new(gl, &sky_models::sun(), &quad_indices(1))?;
            let moon = SkyMesh::new(gl, &sky_models::moon(), &quad_indices(1))?;
            let star_vertices = sky_models::stars();
            let stars = SkyMesh::new(gl, &star_vertices, &quad_indices(star_vertices.len() / 4))?;
            let (fan, fan_idx) = sky_models::sunrise();
            let sunrise = SkyMesh::new(gl, &fan, &fan_idx)?;
            let end_sky = SkyMesh::new(gl, &sky_models::end_sky(), &quad_indices(6))?;
            let white = upload_image(
                gl,
                &image::RgbaImage::from_pixel(1, 1, image::Rgba([255; 4])),
                false,
            )
            .ok_or("couldn't create a texture")?;
            Ok(SkyGl {
                bg_inv: b("u_inv"),
                bg_sky: b("u_sky"),
                bg_fog: b("u_fog"),
                bg_sky_end: b("u_sky_end"),
                bg_mode: b("u_mode"),
                background,
                empty_vao: gl.create_vertex_array()?,
                geo_mvp: g("u_mvp"),
                geo_tex: g("u_tex"),
                geo_color: g("u_color"),
                geometry,
                sun,
                moon,
                stars,
                sunrise,
                end_sky,
                white,
                sun_tex: None,
                moon_tex: Vec::new(),
                end_tex: None,
            })
        }
    }

    unsafe fn upload_textures(&mut self, gl: &glow::Context, textures: &SkyTextures) {
        unsafe {
            self.delete_textures(gl);
            self.sun_tex = upload_image(gl, &textures.sun, false);
            self.moon_tex = textures
                .moon
                .iter()
                .filter_map(|m| upload_image(gl, m, false))
                .collect();
            self.end_tex = upload_image(gl, &textures.end_sky, true);
        }
    }

    unsafe fn delete_textures(&mut self, gl: &glow::Context) {
        unsafe {
            for t in self
                .sun_tex
                .take()
                .into_iter()
                .chain(self.moon_tex.drain(..))
                .chain(self.end_tex.take())
            {
                gl.delete_texture(t);
            }
        }
    }

    unsafe fn background(&self, gl: &glow::Context, f: &FrameParams, dark: bool) {
        unsafe {
            let sky = &f.sky;
            gl.use_program(Some(self.background));
            gl.uniform_matrix_4_f32_slice(
                self.bg_inv.as_ref(),
                false,
                &f.sky_view_proj.inverse().to_cols_array(),
            );
            gl.uniform_3_f32(self.bg_sky.as_ref(), sky.sky[0], sky.sky[1], sky.sky[2]);
            gl.uniform_3_f32(self.bg_fog.as_ref(), sky.fog[0], sky.fog[1], sky.fog[2]);
            gl.uniform_1_f32(self.bg_sky_end.as_ref(), sky.sky_end);
            gl.uniform_1_f32(self.bg_mode.as_ref(), if dark { 1.0 } else { 0.0 });
            gl.bind_vertex_array(Some(self.empty_vao));
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
        }
    }

    unsafe fn geometry(
        &self,
        gl: &glow::Context,
        mesh: &SkyMesh,
        mvp: Mat4,
        tex: Option<glow::Texture>,
        color: [f32; 4],
    ) {
        unsafe {
            gl.uniform_matrix_4_f32_slice(self.geo_mvp.as_ref(), false, &mvp.to_cols_array());
            gl.uniform_4_f32(
                self.geo_color.as_ref(),
                color[0],
                color[1],
                color[2],
                color[3],
            );
            gl.bind_texture(glow::TEXTURE_2D, Some(tex.unwrap_or(self.white)));
            mesh.draw(gl);
        }
    }

    /// `LevelRenderer.addSkyPass`.
    unsafe fn draw(&self, gl: &glow::Context, f: &FrameParams) {
        let sky = &f.sky;
        let vp = f.sky_view_proj;
        unsafe {
            gl.disable(glow::DEPTH_TEST);
            gl.depth_mask(false);
            gl.disable(glow::CULL_FACE);
            gl.active_texture(glow::TEXTURE0);
            match sky.skybox {
                Skybox::None => {}
                Skybox::End => {
                    gl.use_program(Some(self.geometry));
                    gl.uniform_1_i32(self.geo_tex.as_ref(), 0);
                    gl.enable(glow::BLEND);
                    gl.blend_func(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA);
                    self.geometry(gl, &self.end_sky, vp, self.end_tex, [1.0; 4]);
                }
                Skybox::Overworld => {
                    gl.disable(glow::BLEND);
                    self.background(gl, f, false);
                    gl.use_program(Some(self.geometry));
                    gl.uniform_1_i32(self.geo_tex.as_ref(), 0);
                    gl.enable(glow::BLEND);
                    // the glow on the horizon at sunrise and sunset
                    let glow_alpha = sky.sunrise[3];
                    if glow_alpha > 0.001 {
                        gl.blend_func(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA);
                        let turn = if sky.sun_angle.sin() < 0.0 {
                            180.0f32
                        } else {
                            0.0
                        };
                        let m = Mat4::from_rotation_x(90f32.to_radians())
                            * Mat4::from_rotation_z((turn + 90.0).to_radians())
                            * Mat4::from_scale(Vec3::new(1.0, 1.0, glow_alpha));
                        self.geometry(gl, &self.sunrise, vp * m, None, sky.sunrise);
                    }
                    // sun, moon and stars add light to the sky
                    gl.blend_func(glow::SRC_ALPHA, glow::ONE);
                    let base = Mat4::from_rotation_y(-90f32.to_radians());
                    let place = |angle: f32, size: f32| {
                        base * Mat4::from_rotation_x(angle)
                            * Mat4::from_translation(Vec3::new(0.0, 100.0, 0.0))
                            * Mat4::from_scale(Vec3::new(size, 1.0, size))
                    };
                    let a = sky.celestial_alpha;
                    self.geometry(
                        gl,
                        &self.sun,
                        vp * place(sky.sun_angle, 30.0),
                        self.sun_tex,
                        [1.0, 1.0, 1.0, a],
                    );
                    let moon_tex = self.moon_tex.get(sky.moon_phase).copied().or(self.sun_tex);
                    self.geometry(
                        gl,
                        &self.moon,
                        vp * place(sky.moon_angle, 20.0),
                        moon_tex,
                        [1.0, 1.0, 1.0, a],
                    );
                    let b = sky.star_brightness;
                    if b > 0.0 {
                        let m = base * Mat4::from_rotation_x(sky.star_angle);
                        self.geometry(gl, &self.stars, vp * m, None, [b; 4]);
                    }
                    gl.disable(glow::BLEND);
                    if sky.dark_disc {
                        self.background(gl, f, true);
                    }
                }
            }
            gl.disable(glow::BLEND);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.bind_vertex_array(None);
        }
    }

    unsafe fn delete(&mut self, gl: &glow::Context) {
        unsafe {
            self.delete_textures(gl);
            gl.delete_texture(self.white);
            for m in [
                &self.sun,
                &self.moon,
                &self.stars,
                &self.sunrise,
                &self.end_sky,
            ] {
                m.delete(gl);
            }
            gl.delete_vertex_array(self.empty_vao);
            gl.delete_program(self.background);
            gl.delete_program(self.geometry);
        }
    }
}

impl CloudGl {
    unsafe fn new(gl: &glow::Context, version: Version) -> Result<CloudGl, String> {
        unsafe {
            let program = compile(
                gl,
                version,
                CLOUD_VERTEX,
                CLOUD_FRAGMENT,
                &["a_pos", "a_shade"],
            )?;
            let u = |name: &str| gl.get_uniform_location(program, name);
            let vao = gl.create_vertex_array()?;
            let vbo = gl.create_buffer()?;
            let ebo = gl.create_buffer()?;
            gl.bind_vertex_array(Some(vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(ebo));
            let stride = std::mem::size_of::<CloudVertex>() as i32;
            gl.enable_vertex_attrib_array(0);
            gl.vertex_attrib_pointer_f32(0, 3, glow::FLOAT, false, stride, 0);
            gl.enable_vertex_attrib_array(1);
            gl.vertex_attrib_pointer_f32(1, 1, glow::FLOAT, false, stride, 12);
            gl.bind_vertex_array(None);
            Ok(CloudGl {
                u_view_proj: u("u_view_proj"),
                u_offset: u("u_offset"),
                u_color: u("u_color"),
                u_fade: u("u_fade"),
                program,
                vao,
                vbo,
                ebo,
                count: 0,
            })
        }
    }

    unsafe fn upload(&mut self, gl: &glow::Context, mesh: &CloudMesh) {
        unsafe {
            gl.bind_vertex_array(Some(self.vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.vbo));
            gl.buffer_data_u8_slice(
                glow::ARRAY_BUFFER,
                bytemuck::cast_slice(&mesh.vertices),
                glow::STATIC_DRAW,
            );
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(self.ebo));
            gl.buffer_data_u8_slice(
                glow::ELEMENT_ARRAY_BUFFER,
                bytemuck::cast_slice(&mesh.indices),
                glow::STATIC_DRAW,
            );
            gl.bind_vertex_array(None);
            self.count = mesh.indices.len() as i32;
        }
    }

    unsafe fn draw(&self, gl: &glow::Context, f: &FrameParams, c: &CloudDraw) {
        if self.count == 0 {
            return;
        }
        unsafe {
            gl.use_program(Some(self.program));
            gl.uniform_matrix_4_f32_slice(
                self.u_view_proj.as_ref(),
                false,
                &f.view_proj.to_cols_array(),
            );
            gl.uniform_3_f32(
                self.u_offset.as_ref(),
                c.offset[0],
                c.offset[1],
                c.offset[2],
            );
            gl.uniform_4_f32(
                self.u_color.as_ref(),
                c.color[0],
                c.color[1],
                c.color[2],
                c.color[3],
            );
            gl.uniform_1_f32(self.u_fade.as_ref(), c.fade_end.max(1.0));
            gl.enable(glow::DEPTH_TEST);
            gl.depth_func(glow::LEQUAL);
            gl.depth_mask(true);
            gl.enable(glow::CULL_FACE);
            gl.cull_face(glow::BACK);
            gl.front_face(glow::CCW);
            gl.enable(glow::BLEND);
            gl.blend_func(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA);
            gl.bind_vertex_array(Some(self.vao));
            gl.draw_elements(glow::TRIANGLES, self.count, glow::UNSIGNED_INT, 0);
            gl.bind_vertex_array(None);
            gl.disable(glow::BLEND);
        }
    }

    unsafe fn delete(&self, gl: &glow::Context) {
        unsafe {
            gl.delete_vertex_array(self.vao);
            gl.delete_buffer(self.vbo);
            gl.delete_buffer(self.ebo);
            gl.delete_program(self.program);
        }
    }
}

impl Gl {
    unsafe fn new(gl: &glow::Context, version: Version) -> Result<Gl, String> {
        if version == Version::Unsupported {
            let v = unsafe { gl.get_parameter_string(glow::VERSION) };
            return Err(format!(
                "the 3D view needs OpenGL 3.1 or newer (this computer has {v})"
            ));
        }
        unsafe {
            let program = compile(
                gl,
                version,
                VERTEX,
                FRAGMENT,
                &["a_pos", "a_uv", "a_tex", "a_color", "a_light"],
            )?;
            let u = |name: &str| gl.get_uniform_location(program, name);
            let dyn_vao = gl.create_vertex_array()?;
            let dyn_vbo = gl.create_buffer()?;
            let dyn_ebo = gl.create_buffer()?;
            gl.bind_vertex_array(Some(dyn_vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(dyn_vbo));
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(dyn_ebo));
            setup_attributes(gl);
            gl.bind_vertex_array(None);
            let max_layers = gl
                .get_parameter_i32(glow::MAX_ARRAY_TEXTURE_LAYERS)
                .max(256);
            let mut sky = SkyGl::new(gl, version)?;
            sky.upload_textures(gl, &SkyTextures::procedural());
            let mut state = Gl {
                u_view_proj: u("u_view_proj"),
                u_offset: u("u_offset"),
                u_tex: u("u_tex"),
                u_fog: u("u_fog"),
                u_fog_dist: u("u_fog_dist"),
                u_cutoff: u("u_cutoff"),
                u_lit: u("u_lit"),
                u_sky_factor: u("u_sky_factor"),
                u_sky_light: u("u_sky_light"),
                u_ambient: u("u_ambient"),
                program,
                texture: None,
                texture_table: 0,
                max_layers,
                sections: HashMap::new(),
                dyn_vao,
                dyn_vbo,
                dyn_ebo,
                sky,
                clouds: CloudGl::new(gl, version)?,
            };
            // a 1-layer white texture until the block table arrives
            state.upload_layers(gl, &[vec![255u8; 16 * 16 * 4]]);
            Ok(state)
        }
    }

    unsafe fn upload_textures(&mut self, gl: &glow::Context, table: &BlockTable) {
        let max = self.max_layers as usize;
        let layers = if table.textures.layers.len() > max {
            tracing::warn!(
                "the GPU supports {max} texture layers, {} needed; some blocks will be plain",
                table.textures.layers.len()
            );
            &table.textures.layers[..max]
        } else {
            &table.textures.layers[..]
        };
        unsafe { self.upload_layers(gl, layers) };
    }

    unsafe fn upload_layers(&mut self, gl: &glow::Context, layers: &[Vec<u8>]) {
        unsafe {
            if let Some(t) = self.texture.take() {
                gl.delete_texture(t);
            }
            let Ok(tex) = gl.create_texture() else {
                return;
            };
            gl.bind_texture(glow::TEXTURE_2D_ARRAY, Some(tex));
            let mut data = Vec::with_capacity(layers.len() * 16 * 16 * 4);
            for l in layers {
                data.extend_from_slice(l);
            }
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
            gl.tex_image_3d(
                glow::TEXTURE_2D_ARRAY,
                0,
                glow::RGBA8 as i32,
                16,
                16,
                layers.len() as i32,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(&data)),
            );
            gl.tex_parameter_i32(glow::TEXTURE_2D_ARRAY, glow::TEXTURE_MAX_LEVEL, 4);
            gl.generate_mipmap(glow::TEXTURE_2D_ARRAY);
            gl.tex_parameter_i32(
                glow::TEXTURE_2D_ARRAY,
                glow::TEXTURE_MIN_FILTER,
                glow::NEAREST_MIPMAP_LINEAR as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D_ARRAY,
                glow::TEXTURE_MAG_FILTER,
                glow::NEAREST as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D_ARRAY,
                glow::TEXTURE_WRAP_S,
                glow::REPEAT as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D_ARRAY,
                glow::TEXTURE_WRAP_T,
                glow::REPEAT as i32,
            );
            gl.bind_texture(glow::TEXTURE_2D_ARRAY, None);
            self.texture = Some(tex);
        }
    }

    unsafe fn draw(&mut self, gl: &glow::Context, f: &FrameParams) {
        let sky = &f.sky;
        unsafe {
            // below the sky (and in the Nether) the fog color shows
            gl.color_mask(true, true, true, true);
            gl.clear_color(sky.fog[0], sky.fog[1], sky.fog[2], 1.0);
            gl.clear_depth_f32(1.0);
            gl.depth_mask(true);
            gl.clear(glow::COLOR_BUFFER_BIT | glow::DEPTH_BUFFER_BIT);
            // keep the window opaque: never write alpha
            gl.color_mask(true, true, true, false);
            self.sky.draw(gl, f);

            gl.use_program(Some(self.program));
            gl.uniform_matrix_4_f32_slice(
                self.u_view_proj.as_ref(),
                false,
                &f.view_proj.to_cols_array(),
            );
            gl.uniform_1_i32(self.u_tex.as_ref(), 0);
            gl.uniform_3_f32(self.u_fog.as_ref(), sky.fog[0], sky.fog[1], sky.fog[2]);
            gl.uniform_4_f32(
                self.u_fog_dist.as_ref(),
                sky.env_fog[0],
                sky.env_fog[1],
                sky.rd_fog[0],
                sky.rd_fog[1],
            );
            gl.uniform_1_f32(self.u_lit.as_ref(), if f.lit { 1.0 } else { 0.0 });
            gl.uniform_1_f32(self.u_sky_factor.as_ref(), sky.light.sky_factor);
            let c = sky.light.sky_color;
            gl.uniform_3_f32(self.u_sky_light.as_ref(), c[0], c[1], c[2]);
            gl.uniform_1_f32(self.u_ambient.as_ref(), sky.light.ambient);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D_ARRAY, self.texture);

            gl.enable(glow::DEPTH_TEST);
            gl.depth_func(glow::LEQUAL);
            gl.depth_mask(true);
            gl.enable(glow::CULL_FACE);
            gl.cull_face(glow::BACK);
            gl.front_face(glow::CCW);
            gl.disable(glow::BLEND);

            let offset = |origin: [i32; 3]| {
                [
                    (origin[0] as f64 - f.camera[0]) as f32,
                    (origin[1] as f64 - f.camera[1]) as f32,
                    (origin[2] as f64 - f.camera[2]) as f32,
                ]
            };

            // solid and cutout, front to back
            for (layer, cutoff) in [(0usize, 0.0f32), (1, 0.5)] {
                gl.uniform_1_f32(self.u_cutoff.as_ref(), cutoff);
                for key in &f.sections {
                    let Some(s) = self.sections.get(key) else {
                        continue;
                    };
                    let (first, count) = s.ranges[layer];
                    if count == 0 {
                        continue;
                    }
                    let o = offset(s.origin);
                    gl.uniform_3_f32(self.u_offset.as_ref(), o[0], o[1], o[2]);
                    gl.bind_vertex_array(Some(s.vao));
                    gl.draw_elements(glow::TRIANGLES, count, glow::UNSIGNED_INT, first * 4);
                }
            }

            // entities
            if !f.dynamic_indices.is_empty() {
                gl.uniform_1_f32(self.u_cutoff.as_ref(), 0.5);
                gl.uniform_3_f32(self.u_offset.as_ref(), 0.0, 0.0, 0.0);
                gl.bind_vertex_array(Some(self.dyn_vao));
                gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.dyn_vbo));
                gl.buffer_data_u8_slice(
                    glow::ARRAY_BUFFER,
                    bytemuck::cast_slice(&f.dynamic),
                    glow::STREAM_DRAW,
                );
                gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(self.dyn_ebo));
                gl.buffer_data_u8_slice(
                    glow::ELEMENT_ARRAY_BUFFER,
                    bytemuck::cast_slice(&f.dynamic_indices),
                    glow::STREAM_DRAW,
                );
                gl.draw_elements(
                    glow::TRIANGLES,
                    f.dynamic_indices.len() as i32,
                    glow::UNSIGNED_INT,
                    0,
                );
            }

            // clouds, before water and glass so those blend over them
            if let Some(c) = &f.clouds {
                self.clouds.draw(gl, f, c);
                gl.use_program(Some(self.program));
                gl.enable(glow::CULL_FACE);
            }

            // translucent, back to front, without writing depth
            gl.enable(glow::BLEND);
            gl.blend_func_separate(
                glow::SRC_ALPHA,
                glow::ONE_MINUS_SRC_ALPHA,
                glow::ONE,
                glow::ONE_MINUS_SRC_ALPHA,
            );
            gl.depth_mask(false);
            gl.uniform_1_f32(self.u_cutoff.as_ref(), 0.01);
            for key in f.sections.iter().rev() {
                let Some(s) = self.sections.get(key) else {
                    continue;
                };
                let (first, count) = s.ranges[2];
                if count == 0 {
                    continue;
                }
                let o = offset(s.origin);
                gl.uniform_3_f32(self.u_offset.as_ref(), o[0], o[1], o[2]);
                gl.bind_vertex_array(Some(s.vao));
                gl.draw_elements(glow::TRIANGLES, count, glow::UNSIGNED_INT, first * 4);
            }
            gl.depth_mask(true);
            gl.disable(glow::BLEND);
            gl.bind_vertex_array(None);
            gl.bind_texture(glow::TEXTURE_2D_ARRAY, None);
            gl.disable(glow::DEPTH_TEST);
            gl.disable(glow::CULL_FACE);
            gl.color_mask(true, true, true, true);
        }
    }

    unsafe fn delete(mut self, gl: &glow::Context) {
        unsafe {
            for (_, s) in self.sections.drain() {
                s.delete(gl);
            }
            if let Some(t) = self.texture.take() {
                gl.delete_texture(t);
            }
            gl.delete_vertex_array(self.dyn_vao);
            gl.delete_buffer(self.dyn_vbo);
            gl.delete_buffer(self.dyn_ebo);
            gl.delete_program(self.program);
            self.sky.delete(gl);
            self.clouds.delete(gl);
        }
    }
}

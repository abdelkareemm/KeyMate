//! Draws decoded NV12 pictures with a GL shader: the viewer uploads the two planes as they came out of the
//! decoder and the GPU converts to RGB while drawing, so no CPU time goes into colour conversion (a 4 Mpixel
//! picture costs about 20 ms on the CPU).

use std::sync::{Arc, Mutex};

use eframe::glow::{self, HasContext};

use crate::decode::Nv12;

const FRAG: &str = r#"
in vec2 uv;
out vec4 color;
uniform sampler2D ytex;
uniform sampler2D uvtex;
uniform float hd;
void main() {
    float y = (texture(ytex, uv).r - 16.0 / 255.0) * (255.0 / 219.0);
    vec2 c = (texture(uvtex, uv).rg - 128.0 / 255.0) * (255.0 / 224.0);
    vec3 rgb = hd > 0.5
        ? vec3(y + 1.5748 * c.y, y - 0.1873 * c.x - 0.4681 * c.y, y + 1.8556 * c.x)
        : vec3(y + 1.402 * c.y, y - 0.3441 * c.x - 0.7141 * c.y, y + 1.772 * c.x);
    color = vec4(clamp(rgb, 0.0, 1.0), 1.0);
}
"#;

const VERT: &str = r#"
out vec2 uv;
void main() {
    vec2 p = vec2(float(gl_VertexID & 1), float(gl_VertexID >> 1));
    uv = vec2(p.x, 1.0 - p.y);
    gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);
}
"#;

struct Gl {
    prog: glow::Program,
    vao: glow::VertexArray,
    y: glow::Texture,
    uv: glow::Texture,
    dims: (usize, usize),
}

#[derive(Default)]
struct Shared {
    pending: Option<Nv12>,
    size: (usize, usize),
    gl: Option<Gl>,
    broken: bool,
}

/// The picture being shown plus its GL state; cheap to clone (all clones share one surface).
#[derive(Clone, Default)]
pub struct Nv12Surface(Arc<Mutex<Shared>>);

impl Nv12Surface {
    /// Hands over the newest picture; it is uploaded on the next paint.
    pub fn set(&self, n: Nv12) {
        let mut s = self.0.lock().unwrap_or_else(|e| e.into_inner());
        s.size = (n.width, n.height);
        s.pending = Some(n);
    }

    /// The GL context cannot run the shader: the caller must convert on the CPU instead.
    pub fn broken(&self) -> bool {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).broken
    }

    /// Paint callback body; the viewport is already the picture's rectangle.
    pub fn paint(&self, gl: &Arc<glow::Context>) {
        let mut s = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if s.broken {
            return;
        }
        if s.gl.is_none() {
            match unsafe { Gl::new(gl) } {
                Ok(g) => s.gl = Some(g),
                Err(e) => {
                    eprintln!(
                        "keymate-remote: NV12 shader unavailable ({e}); converting on the CPU"
                    );
                    s.broken = true;
                    return;
                }
            }
        }
        let Shared {
            pending,
            gl: g,
            size,
            ..
        } = &mut *s;
        let Some(g) = g.as_mut() else { return };
        // SAFETY: GL calls on the paint thread's current context, with objects created by it.
        unsafe {
            if let Some(n) = pending.take() {
                g.upload(gl, &n);
            }
            if g.dims == (0, 0) {
                return;
            }
            gl.use_program(Some(g.prog));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(g.y));
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, Some(g.uv));
            let loc = |n: &str| gl.get_uniform_location(g.prog, n);
            gl.uniform_1_i32(loc("ytex").as_ref(), 0);
            gl.uniform_1_i32(loc("uvtex").as_ref(), 1);
            gl.uniform_1_f32(loc("hd").as_ref(), if size.1 >= 720 { 1.0 } else { 0.0 });
            gl.disable(glow::BLEND);
            gl.disable(glow::DEPTH_TEST);
            gl.bind_vertex_array(Some(g.vao));
            gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
            gl.bind_vertex_array(None);
            gl.active_texture(glow::TEXTURE0);
            gl.enable(glow::BLEND);
        }
    }
}

impl Gl {
    unsafe fn new(gl: &glow::Context) -> Result<Gl, String> {
        // SAFETY: GL calls on the current context.
        unsafe {
            let v = gl.version();
            if v.major < 3 {
                return Err(format!(
                    "OpenGL {}.{} lacks what the shader needs",
                    v.major, v.minor
                ));
            }
            let head = if v.is_embedded {
                "#version 300 es\nprecision highp float;\nprecision highp int;\n"
            } else {
                "#version 330 core\n"
            };
            let prog = gl.create_program()?;
            let mut shaders = Vec::new();
            for (kind, src) in [(glow::VERTEX_SHADER, VERT), (glow::FRAGMENT_SHADER, FRAG)] {
                let sh = gl.create_shader(kind)?;
                gl.shader_source(sh, &format!("{head}{src}"));
                gl.compile_shader(sh);
                if !gl.get_shader_compile_status(sh) {
                    return Err(gl.get_shader_info_log(sh));
                }
                gl.attach_shader(prog, sh);
                shaders.push(sh);
            }
            gl.link_program(prog);
            if !gl.get_program_link_status(prog) {
                return Err(gl.get_program_info_log(prog));
            }
            for sh in shaders {
                gl.detach_shader(prog, sh);
                gl.delete_shader(sh);
            }
            let vao = gl.create_vertex_array()?;
            let plane = |gl: &glow::Context| -> Result<glow::Texture, String> {
                let t = gl.create_texture()?;
                gl.bind_texture(glow::TEXTURE_2D, Some(t));
                for (p, val) in [
                    (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
                    (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
                    (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
                    (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
                ] {
                    gl.tex_parameter_i32(glow::TEXTURE_2D, p, val as i32);
                }
                Ok(t)
            };
            let y = plane(gl)?;
            let uv = plane(gl)?;
            Ok(Gl {
                prog,
                vao,
                y,
                uv,
                dims: (0, 0),
            })
        }
    }

    unsafe fn upload(&mut self, gl: &glow::Context, n: &Nv12) {
        let (w, h) = (n.width, n.height);
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        // SAFETY: GL calls on the current context; the slices outlive the calls.
        unsafe {
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            let same = self.dims == (w, h);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.y));
            gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, n.pitch as i32);
            let ydata = glow::PixelUnpackData::Slice(Some(&n.data[..n.pitch * h.min(n.rows)]));
            if same {
                gl.tex_sub_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    0,
                    0,
                    w as i32,
                    h as i32,
                    glow::RED,
                    glow::UNSIGNED_BYTE,
                    ydata,
                );
            } else {
                gl.tex_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    glow::R8 as i32,
                    w as i32,
                    h as i32,
                    0,
                    glow::RED,
                    glow::UNSIGNED_BYTE,
                    ydata,
                );
            }
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.uv));
            gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, (n.pitch / 2) as i32);
            let uvstart = n.pitch * n.rows;
            let uvdata =
                glow::PixelUnpackData::Slice(Some(&n.data[uvstart..uvstart + n.pitch * ch]));
            if same {
                gl.tex_sub_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    0,
                    0,
                    cw as i32,
                    ch as i32,
                    glow::RG,
                    glow::UNSIGNED_BYTE,
                    uvdata,
                );
            } else {
                gl.tex_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    glow::RG8 as i32,
                    cw as i32,
                    ch as i32,
                    0,
                    glow::RG,
                    glow::UNSIGNED_BYTE,
                    uvdata,
                );
            }
            gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
            self.dims = (w, h);
        }
    }
}

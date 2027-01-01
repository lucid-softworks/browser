//! WebGL 2 state. Indices are private to one Gl. Only unreachable texture slots can be reused.
use super::*;
const MAX_LOD_BIAS: f32 = 16.;

pub(super) mod enums;
pub(super) mod feedback;
pub(super) mod formats;
mod images;
pub(super) fn supported(ctx: &mut Ctx) -> Value {
    let mut names = images::compressed::NAMES.map(Value::str).to_vec();
    names.extend([
        Value::str("EXT_color_buffer_float"),
        Value::str("EXT_float_blend"),
    ]);
    ctx.make_array(names)
}

impl State {
    pub(super) fn extension(&mut self, ctx: &mut Ctx, name: &str) -> Js {
        let color = name.eq_ignore_ascii_case("EXT_color_buffer_float");
        if !color && !name.eq_ignore_ascii_case("EXT_float_blend") {
            return self.compressed_extension(ctx, name);
        }
        // Enabling EXT_color_buffer_float implicitly enables float blending.
        if self.float_blend.is_none() {
            self.float_blend = Some(object(ctx, &[])?);
        }
        if color {
            if self.images.float_color.is_none() {
                self.images.float_color = Some(object(ctx, &[])?);
            }
            Ok(self.images.float_color.clone().unwrap())
        } else {
            Ok(self.float_blend.clone().unwrap())
        }
    }
    pub(super) fn float_color(&self) -> bool {
        self.images.float_color.is_some()
    }
}
mod queries;
pub(super) mod tests_and_masks;
const VOLUME_SIDE: i32 = 512;
const ARRAY_LAYERS: i32 = 256;
macro_rules! constants {

    ($($k:ident=$v:expr),* $(,)?) => {
        $(pub(super) const $k:i32=$v;)*
        pub(super) const CONSTANTS:&[(&str,i32)]=&[$((stringify!($k),$k)),*];
    }
}
constants!(
    CULL_FACE = 0xb44,
    CULL_FACE_MODE = 0xb45,
    COLOR_WRITEMASK = 0xc23,
    FRONT = 0x0404,
    FRONT_AND_BACK = 0x0408,
    STENCIL_TEST = 0x0B90,
    CW = 0x0900,
    CCW = 0x0901,
    FRONT_FACE = 0x0B46,
    DEPTH_RANGE = 0x0B70,
    DEPTH_WRITEMASK = 0x0B72,
    DEPTH_CLEAR_VALUE = 0x0B73,
    DEPTH_FUNC = 0x0B74,
    STENCIL_CLEAR_VALUE = 0x0B91,
    STENCIL_FUNC = 0x0B92,
    STENCIL_FAIL = 0x0B94,
    STENCIL_PASS_DEPTH_FAIL = 0x0B95,
    STENCIL_PASS_DEPTH_PASS = 0x0B96,
    STENCIL_REF = 0x0B97,
    STENCIL_VALUE_MASK = 0x0B93,
    STENCIL_WRITEMASK = 0x0B98,
    STENCIL_BACK_FUNC = 0x8800,
    STENCIL_BACK_FAIL = 0x8801,
    STENCIL_BACK_PASS_DEPTH_FAIL = 0x8802,
    STENCIL_BACK_PASS_DEPTH_PASS = 0x8803,
    STENCIL_BACK_REF = 0x8CA3,
    STENCIL_BACK_VALUE_MASK = 0x8CA4,
    STENCIL_BACK_WRITEMASK = 0x8CA5,
    DEPTH_COMPONENT = 0x1902,
    NEVER = 0x0200,
    LESS = 0x0201,
    EQUAL = 0x0202,
    LEQUAL = 0x0203,
    GREATER = 0x0204,
    NOTEQUAL = 0x0205,
    GEQUAL = 0x0206,
    ALWAYS = 0x0207,
    KEEP = 0x1E00,
    REPLACE = 0x1E01,
    INCR = 0x1E02,
    DECR = 0x1E03,
    INVERT = 0x150A,
    INCR_WRAP = 0x8507,
    DECR_WRAP = 0x8508,
    DEPTH_COMPONENT16 = 0x81A5,
    STENCIL_INDEX8 = 0x8D48,
    DEPTH_STENCIL = 0x84F9,
    FRAMEBUFFER_UNSUPPORTED = 0x8CDD,
    DEPTH_COMPONENT24 = 0x81A6,
    DEPTH_COMPONENT32F = 0x8CAC,
    DEPTH32F_STENCIL8 = 0x8CAD,
    FLOAT_32_UNSIGNED_INT_24_8_REV = 0x8DAD,
    UNSIGNED_INT_24_8 = 0x84FA,
    DEPTH24_STENCIL8 = 0x88F0,
    NEAREST_MIPMAP_NEAREST = 0x2700,
    LINEAR_MIPMAP_NEAREST = 0x2701,
    NEAREST_MIPMAP_LINEAR = 0x2702,
    LINEAR_MIPMAP_LINEAR = 0x2703,
    RGBA4 = 0x8056,
    RGB5_A1 = 0x8057,
    RGB565 = 0x8D62,
    FRAMEBUFFER_INCOMPLETE_DIMENSIONS = 0x8CD9,
    TEXTURE_BASE_LEVEL = 0x813C,
    TEXTURE_MAX_LEVEL = 0x813D,
    TEXTURE_IMMUTABLE_FORMAT = 0x912F,
    TEXTURE_IMMUTABLE_LEVELS = 0x82DF,
    COLOR_CLEAR_VALUE = 0x0C22,
    SAMPLE_BUFFERS = 0x80A8,
    SAMPLES = 0x80A9,
    SHADER_TYPE = 0x8B4F,
    DELETE_STATUS = 0x8B80,
    VALIDATE_STATUS = 0x8B83,
    ATTACHED_SHADERS = 0x8B85,
    ACTIVE_UNIFORMS = 0x8B86,
    ACTIVE_ATTRIBUTES = 0x8B89,
    CURRENT_PROGRAM = 0x8B8D,
    FRAMEBUFFER_INCOMPLETE_MULTISAMPLE = 0x8D56,
    MAX_SAMPLES = 0x8D57,
    TEXTURE_CUBE_MAP = 0x8513,
    TEXTURE_BINDING_CUBE_MAP = 0x8514,
    TEXTURE_CUBE_MAP_POSITIVE_X = 0x8515,
    TEXTURE_CUBE_MAP_NEGATIVE_Z = 0x851A,
    MAX_CUBE_MAP_TEXTURE_SIZE = 0x851C,
    TEXTURE_BINDING_3D = 0x806A,
    TEXTURE_3D = 0x806F,
    TEXTURE_WRAP_R = 0x8072,
    MAX_3D_TEXTURE_SIZE = 0x8073,
    MAX_ARRAY_TEXTURE_LAYERS = 0x88FF,
    TEXTURE_2D_ARRAY = 0x8C1A,
    TEXTURE_BINDING_2D_ARRAY = 0x8C1D,
    MIRRORED_REPEAT = 0x8370,
    TEXTURE_MIN_LOD = 0x813A,
    TEXTURE_MAX_LOD = 0x813B,
    TEXTURE_COMPARE_MODE = 0x884C,
    TEXTURE_COMPARE_FUNC = 0x884D,
    COMPARE_REF_TO_TEXTURE = 0x884E,
    SAMPLER_BINDING = 0x8919,
    ZERO = 0,
    ONE = 1,
    SRC_COLOR = 0x0300,
    ONE_MINUS_SRC_COLOR = 0x0301,
    SRC_ALPHA = 0x0302,
    ONE_MINUS_SRC_ALPHA = 0x0303,
    DST_ALPHA = 0x0304,
    ONE_MINUS_DST_ALPHA = 0x0305,
    DST_COLOR = 0x0306,
    ONE_MINUS_DST_COLOR = 0x0307,
    SRC_ALPHA_SATURATE = 0x0308,
    FUNC_ADD = 0x8006,
    BLEND_EQUATION = 0x8009,
    BLEND_EQUATION_RGB = 0x8009,
    BLEND_EQUATION_ALPHA = 0x883D,
    FUNC_SUBTRACT = 0x800A,
    FUNC_REVERSE_SUBTRACT = 0x800B,
    BLEND_DST_RGB = 0x80C8,
    BLEND_SRC_RGB = 0x80C9,
    BLEND_DST_ALPHA = 0x80CA,
    BLEND_SRC_ALPHA = 0x80CB,
    CONSTANT_COLOR = 0x8001,
    ONE_MINUS_CONSTANT_COLOR = 0x8002,
    CONSTANT_ALPHA = 0x8003,
    ONE_MINUS_CONSTANT_ALPHA = 0x8004,
    BLEND_COLOR = 0x8005,
    BLEND = 0x0BE2,
    MIN = 0x8007,
    MAX = 0x8008,
    BYTE = 0x1400,
    SHORT = 0x1402,
    INT = 0x1404,
    LINES = 1,
    LINE_LOOP = 2,
    LINE_STRIP = 3,
    TRIANGLE_STRIP = 5,
    TRIANGLE_FAN = 6,
    CURRENT_VERTEX_ATTRIB = 0x8626,
    VERTEX_ATTRIB_ARRAY_INTEGER = 0x88fd,
    VERTEX_ATTRIB_ARRAY_NORMALIZED = 0x886a,
    VERTEX_ATTRIB_ARRAY_POINTER = 0x8645,
    VERTEX_ATTRIB_ARRAY_SIZE = 0x8623,
    VERTEX_ATTRIB_ARRAY_STRIDE = 0x8624,
    VERTEX_ATTRIB_ARRAY_TYPE = 0x8625,
    VERTEX_ARRAY_BINDING = 0x85b5,
    VERTEX_ATTRIB_ARRAY_DIVISOR = 0x88fe,
    VERTEX_ATTRIB_ARRAY_ENABLED = 0x8622,
    VERTEX_ATTRIB_ARRAY_BUFFER_BINDING = 0x889f,
    ARRAY_BUFFER_BINDING = 0x8894,
    ELEMENT_ARRAY_BUFFER_BINDING = 0x8895,
    COPY_READ_BUFFER = 0x8f36,
    COPY_WRITE_BUFFER = 0x8f37,
    COPY_READ_BUFFER_BINDING = 0x8f36,
    COPY_WRITE_BUFFER_BINDING = 0x8f37,
    PIXEL_PACK_BUFFER = 0x88eb,
    PIXEL_UNPACK_BUFFER = 0x88ec,
    PIXEL_PACK_BUFFER_BINDING = 0x88ed,
    PIXEL_UNPACK_BUFFER_BINDING = 0x88ef,
    TRANSFORM_FEEDBACK_BUFFER = 0x8c8e,
    TRANSFORM_FEEDBACK_BUFFER_BINDING = 0x8c8f,
    TRANSFORM_FEEDBACK_BUFFER_START = 0x8c84,
    TRANSFORM_FEEDBACK_BUFFER_SIZE = 0x8c85,
    UNIFORM_BUFFER = 0x8a11,
    UNIFORM_BUFFER_BINDING = 0x8a28,
    UNIFORM_BUFFER_START = 0x8a29,
    UNIFORM_BUFFER_SIZE = 0x8a2a,
    UNIFORM_BUFFER_OFFSET_ALIGNMENT = 0x8a34,
    MAX_UNIFORM_BUFFER_BINDINGS = 0x8a2f,
    MAX_UNIFORM_BLOCK_SIZE = 0x8a30,
    ACTIVE_UNIFORM_BLOCKS = 0x8a36,
    UNIFORM_OFFSET = 0x8a3b,
    UNIFORM_TYPE = 0x8a37,
    UNIFORM_SIZE = 0x8a38,
    UNIFORM_BLOCK_INDEX = 0x8a3a,
    UNIFORM_BLOCK_ACTIVE_UNIFORMS = 0x8a42,
    UNIFORM_BLOCK_BINDING = 0x8a3f,
    UNIFORM_BLOCK_DATA_SIZE = 0x8a40,
    ACTIVE_TEXTURE = 0x84e0,
    TEXTURE0 = 0x84c0,
    TEXTURE1 = 0x84c1,
    MAX_COMBINED_TEXTURE_IMAGE_UNITS = 0x8b4d,
    MAX_TEXTURE_IMAGE_UNITS = 0x8872,
    ALPHA = 0x1906,
    UNSIGNED_SHORT_4_4_4_4 = 0x8033,
    UNSIGNED_SHORT_5_5_5_1 = 0x8034,
    UNSIGNED_SHORT_5_6_5 = 0x8363,
    IMPLEMENTATION_COLOR_READ_TYPE = 0x8B9A,
    IMPLEMENTATION_COLOR_READ_FORMAT = 0x8B9B,
    UNSIGNED_INT_2_10_10_10_REV = 0x8368,
    UNSIGNED_INT_10F_11F_11F_REV = 0x8C3B,
    UNSIGNED_INT_5_9_9_9_REV = 0x8C3E,
    RED_INTEGER = 0x8D94,
    RGB_INTEGER = 0x8D98,
    RGBA_INTEGER = 0x8D99,
    HALF_FLOAT = 0x140B,
    RG_INTEGER = 0x8228,
    PACK_ALIGNMENT = 0x0D05,
    UNPACK_ROW_LENGTH = 0x0CF2,
    UNPACK_SKIP_ROWS = 0x0CF3,
    UNPACK_SKIP_PIXELS = 0x0CF4,
    PACK_ROW_LENGTH = 0x0D02,
    PACK_SKIP_ROWS = 0x0D03,
    PACK_SKIP_PIXELS = 0x0D04,
    UNPACK_SKIP_IMAGES = 0x806D,
    UNPACK_IMAGE_HEIGHT = 0x806E,
    UNPACK_ALIGNMENT = 0xcf5,
    UNPACK_FLIP_Y_WEBGL = 0x9240,
    UNPACK_PREMULTIPLY_ALPHA_WEBGL = 0x9241,
    UNPACK_COLORSPACE_CONVERSION_WEBGL = 0x9243,
    BROWSER_DEFAULT_WEBGL = 0x9244,
    TEXTURE_2D = 0xde1,
    TEXTURE_BINDING_2D = 0x8069,
    MAX_TEXTURE_SIZE = 0xd33,
    TEXTURE_MIN_FILTER = 0x2801,
    TEXTURE_MAG_FILTER = 0x2800,
    TEXTURE_WRAP_S = 0x2802,
    TEXTURE_WRAP_T = 0x2803,
    CLAMP_TO_EDGE = 0x812f,
    REPEAT = 0x2901,
    NEAREST = 0x2600,
    LINEAR = 0x2601,
    R8 = 0x8229,
    RG8 = 0x822b,
    RGB8 = 0x8051,
    SRGB8_ALPHA8 = 0x8c43,
    RGBA8 = 0x8058,
    RED = 0x1903,
    RG = 0x8227,
    RGB = 0x1907,
    RGBA = 0x1908,
    UNSIGNED_BYTE = 0x1401,
    FRAMEBUFFER = 0x8d40,
    READ_FRAMEBUFFER = 0x8ca8,
    DRAW_FRAMEBUFFER = 0x8ca9,
    FRAMEBUFFER_BINDING = 0x8ca6,
    DRAW_FRAMEBUFFER_BINDING = 0x8ca6,
    READ_FRAMEBUFFER_BINDING = 0x8caa,
    RENDERBUFFER = 0x8d41,
    RENDERBUFFER_BINDING = 0x8ca7,
    MAX_RENDERBUFFER_SIZE = 0x84e8,
    NONE = 0,
    BACK = 0x405,
    READ_BUFFER = 0xc02,
    MAX_COLOR_ATTACHMENTS = 0x8cdf,
    MAX_DRAW_BUFFERS = 0x8824,
    DRAW_BUFFER0 = 0x8825,
    DRAW_BUFFER1 = 0x8826,
    DRAW_BUFFER2 = 0x8827,
    DRAW_BUFFER3 = 0x8828,
    COLOR_ATTACHMENT1 = 0x8ce1,
    COLOR_ATTACHMENT2 = 0x8ce2,
    COLOR_ATTACHMENT3 = 0x8ce3,
    COLOR_ATTACHMENT0 = 0x8ce0,
    FRAMEBUFFER_COMPLETE = 0x8cd5,
    FRAMEBUFFER_INCOMPLETE_ATTACHMENT = 0x8cd6,
    FRAMEBUFFER_INCOMPLETE_MISSING_ATTACHMENT = 0x8cd7,
    INVALID_FRAMEBUFFER_OPERATION = 0x506,
    TEXTURE = 0x1702,
    RENDERBUFFER_WIDTH = 0x8D42,
    RENDERBUFFER_HEIGHT = 0x8D43,
    RENDERBUFFER_INTERNAL_FORMAT = 0x8D44,
    RENDERBUFFER_RED_SIZE = 0x8D50,
    RENDERBUFFER_GREEN_SIZE = 0x8D51,
    RENDERBUFFER_BLUE_SIZE = 0x8D52,
    RENDERBUFFER_ALPHA_SIZE = 0x8D53,
    RENDERBUFFER_DEPTH_SIZE = 0x8D54,
    RENDERBUFFER_STENCIL_SIZE = 0x8D55,
    FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE = 0x8CD0,
    FRAMEBUFFER_ATTACHMENT_OBJECT_NAME = 0x8CD1,
    FRAMEBUFFER_ATTACHMENT_TEXTURE_LEVEL = 0x8CD2,
    FRAMEBUFFER_ATTACHMENT_TEXTURE_CUBE_MAP_FACE = 0x8CD3,
    DEPTH_ATTACHMENT = 0x8D00,
    STENCIL_ATTACHMENT = 0x8D20,
    DEPTH_STENCIL_ATTACHMENT = 0x821A,
    DEPTH = 0x1801,
    STENCIL = 0x1802,
    SRGB = 0x8C40,
    FRAMEBUFFER_ATTACHMENT_COLOR_ENCODING = 0x8210,
    FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE = 0x8211,
    FRAMEBUFFER_ATTACHMENT_RED_SIZE = 0x8212,
    FRAMEBUFFER_ATTACHMENT_GREEN_SIZE = 0x8213,
    FRAMEBUFFER_ATTACHMENT_BLUE_SIZE = 0x8214,
    FRAMEBUFFER_ATTACHMENT_ALPHA_SIZE = 0x8215,
    FRAMEBUFFER_ATTACHMENT_DEPTH_SIZE = 0x8216,
    FRAMEBUFFER_ATTACHMENT_STENCIL_SIZE = 0x8217,
    FRAMEBUFFER_DEFAULT = 0x8218,
    UNSIGNED_NORMALIZED = 0x8C17,
    RENDERBUFFER_SAMPLES = 0x8CAB,
    FRAMEBUFFER_ATTACHMENT_TEXTURE_LAYER = 0x8CD4,
    COLOR = 0x1800,
);
pub(super) const METHODS: &[(&str, usize)] = &[
    ("drawingBufferFormat", 0),
    ("drawingBufferStorage", 3),
    ("depthFunc", 1),
    ("depthRange", 2),
    ("depthMask", 1),
    ("colorMask", 4),
    ("cullFace", 1),
    ("createQuery", 0),
    ("isQuery", 1),
    ("deleteQuery", 1),
    ("beginQuery", 2),
    ("endQuery", 1),
    ("getQuery", 2),
    ("getQueryParameter", 2),
    ("fenceSync", 2),
    ("isSync", 1),
    ("deleteSync", 1),
    ("waitSync", 3),
    ("clientWaitSync", 3),
    ("getSyncParameter", 2),
    ("createTransformFeedback", 0),
    ("isTransformFeedback", 1),
    ("deleteTransformFeedback", 1),
    ("bindTransformFeedback", 2),
    ("beginTransformFeedback", 1),
    ("endTransformFeedback", 0),
    ("pauseTransformFeedback", 0),
    ("resumeTransformFeedback", 0),
    ("getTransformFeedbackVarying", 2),
    ("transformFeedbackVaryings", 3),
    ("compressedTexImage2D", 7),
    ("compressedTexSubImage2D", 8),
    ("compressedTexImage3D", 8),
    ("compressedTexSubImage3D", 10),
    ("hint", 2),
    ("lineWidth", 1),
    ("polygonOffset", 2),
    ("sampleCoverage", 2),
    ("frontFace", 1),
    ("clearStencil", 1),
    ("stencilFunc", 3),
    ("stencilFuncSeparate", 4),
    ("stencilMask", 1),
    ("stencilMaskSeparate", 2),
    ("stencilOp", 3),
    ("stencilOpSeparate", 4),
    ("clearBufferiv", 3),
    ("clearBufferuiv", 3),
    ("clearBufferfi", 4),
    ("blendColor", 4),
    ("blendEquation", 1),
    ("blendEquationSeparate", 2),
    ("blendFunc", 2),
    ("blendFuncSeparate", 4),
    ("isEnabled", 1),
    ("drawRangeElements", 6),
    ("copyBufferSubData", 5),
    ("bindAttribLocation", 3),
    ("deleteShader", 1),
    ("deleteProgram", 1),
    ("isProgram", 1),
    ("detachShader", 2),
    ("getAttachedShaders", 1),
    ("validateProgram", 1),
    ("isShader", 1),
    ("getShaderSource", 1),
    ("deleteBuffer", 1),
    ("isBuffer", 1),
    ("createVertexArray", 0),
    ("bindVertexArray", 1),
    ("deleteVertexArray", 1),
    ("isVertexArray", 1),
    ("vertexAttrib1f", 2),
    ("vertexAttrib1fv", 2),
    ("vertexAttrib2f", 3),
    ("vertexAttrib2fv", 2),
    ("vertexAttrib3f", 4),
    ("vertexAttrib3fv", 2),
    ("vertexAttrib4f", 5),
    ("vertexAttrib4fv", 2),
    ("vertexAttribI4i", 5),
    ("vertexAttribI4iv", 2),
    ("vertexAttribI4ui", 5),
    ("vertexAttribI4uiv", 2),
    ("getBufferParameter", 2),
    ("getShaderPrecisionFormat", 2),
    ("finish", 0),
    ("flush", 0),
    ("vertexAttribIPointer", 5),
    ("getVertexAttribOffset", 2),
    ("getVertexAttrib", 2),
    ("vertexAttribDivisor", 2),
    ("drawArraysInstanced", 4),
    ("drawElementsInstanced", 5),
    ("bindBufferBase", 3),
    ("bindBufferRange", 5),
    ("getIndexedParameter", 2),
    ("getUniformIndices", 2),
    ("getActiveUniforms", 3),
    ("getUniformBlockIndex", 2),
    ("uniformBlockBinding", 3),
    ("getActiveUniformBlockName", 2),
    ("getActiveUniformBlockParameter", 3),
    ("bufferSubData", 3),
    ("getBufferSubData", 3),
    ("activeTexture", 1),
    ("uniform1f", 2),
    ("uniform1fv", 2),
    ("uniform1i", 2),
    ("uniform1iv", 2),
    ("uniform1ui", 2),
    ("uniform1uiv", 2),
    ("uniform2f", 3),
    ("uniform2fv", 2),
    ("uniform2i", 3),
    ("uniform2iv", 2),
    ("uniform2ui", 3),
    ("uniform2uiv", 2),
    ("uniform3f", 4),
    ("uniform3fv", 2),
    ("uniform3i", 4),
    ("uniform3iv", 2),
    ("uniform3ui", 4),
    ("uniform3uiv", 2),
    ("uniform4fv", 2),
    ("uniform4i", 5),
    ("uniform4iv", 2),
    ("uniform4ui", 5),
    ("uniform4uiv", 2),
    ("uniformMatrix2fv", 3),
    ("uniformMatrix2x3fv", 3),
    ("uniformMatrix2x4fv", 3),
    ("uniformMatrix3x2fv", 3),
    ("uniformMatrix3fv", 3),
    ("uniformMatrix3x4fv", 3),
    ("uniformMatrix4x2fv", 3),
    ("uniformMatrix4x3fv", 3),
    ("uniformMatrix4fv", 3),
    ("getUniform", 2),
    ("getActiveUniform", 2),
    ("getActiveAttrib", 2),
    ("getFragDataLocation", 2),
    ("createTexture", 0),
    ("bindTexture", 2),
    ("isTexture", 1),
    ("deleteTexture", 1),
    ("texStorage2D", 5),
    ("pixelStorei", 2),
    ("texImage2D", 6),
    ("texParameterf", 3),
    ("createSampler", 0),
    ("deleteSampler", 1),
    ("isSampler", 1),
    ("bindSampler", 2),
    ("samplerParameteri", 3),
    ("samplerParameterf", 3),
    ("getSamplerParameter", 2),
    ("texImage3D", 10),
    ("texSubImage3D", 11),
    ("texStorage3D", 6),
    ("framebufferTextureLayer", 5),
    ("copyTexSubImage3D", 9),
    ("copyTexImage2D", 8),
    ("copyTexSubImage2D", 8),
    ("generateMipmap", 1),
    ("texSubImage2D", 7),
    ("texParameteri", 3),
    ("getTexParameter", 2),
    ("invalidateFramebuffer", 2),
    ("invalidateSubFramebuffer", 6),
    ("getFramebufferAttachmentParameter", 3),
    ("getRenderbufferParameter", 2),
    ("readBuffer", 1),
    ("drawBuffers", 1),
    ("createFramebuffer", 0),
    ("bindFramebuffer", 2),
    ("isFramebuffer", 1),
    ("deleteFramebuffer", 1),
    ("framebufferTexture2D", 5),
    ("checkFramebufferStatus", 1),
    ("blitFramebuffer", 10),
    ("clearBufferfv", 3),
    ("createRenderbuffer", 0),
    ("bindRenderbuffer", 2),
    ("isRenderbuffer", 1),
    ("deleteRenderbuffer", 1),
    ("renderbufferStorage", 4),
    ("renderbufferStorageMultisample", 5),
    ("getInternalformatParameter", 3),
    ("framebufferRenderbuffer", 4),
    ("isContextLost", 0),
];
#[derive(Default)]
struct Vao {
    attrs: [Attribute; MAX_ATTRIBUTES],
    element: Option<usize>,
    bound: bool,
    deleted: bool,
}
#[derive(Clone, Copy)]
struct Range {
    buffer: usize,
    start: usize,
    size: Option<usize>,
}
#[derive(Default, Clone, Copy)]
pub(super) struct PixelStore {
    alignment: Option<usize>,
    row_length: usize,
    skip_pixels: usize,
    skip_rows: usize,
}
impl PixelStore {
    // Return first byte, row stride and exclusive end. Padding after the
    // last row isn't part of the required buffer size.
    pub(super) fn layout(
        self,
        [w, h]: [usize; 2],
        channels: usize,
    ) -> Option<(usize, usize, usize)> {
        if w == 0 || h == 0 {
            return Some((0, 0, 0));
        }
        let width = if self.row_length == 0 {
            w
        } else {
            self.row_length
        };
        if self.skip_pixels.checked_add(w)? > width {
            return None;
        }
        let stride = width
            .checked_mul(channels)?
            .checked_next_multiple_of(self.alignment.unwrap_or(4))?;
        let start = self
            .skip_rows
            .checked_mul(stride)?
            .checked_add(self.skip_pixels * channels)?;
        let end = start
            .checked_add((h - 1).checked_mul(stride)?)?
            .checked_add(w * channels)?;
        (end <= MAX_BYTES).then_some((start, stride, end))
    }
}
#[derive(Default)]
pub(super) struct State {
    float_blend: Option<Value>,
    pub(super) unpack_p3: bool,
    queries: queries::Queries,
    tf: feedback::Feedback,
    arrays: Pool<Vao>,
    default: Vao,
    vao: Option<usize>,
    pub(super) uniform: Option<usize>,
    bindings: [Option<Range>; 2 * shader::STAGE_BLOCKS],
    feedback: [Option<Range>; feedback::MAX_SEPARATE_ATTRIBS],
    extra: [Option<usize>; 5],
    pub(super) pack_params: PixelStore,
    unpack_params: PixelStore,
    image_height: usize,
    skip_images: usize,
    images: images::Images,
}
impl State {
    // The bound VAO is observable through VERTEX_ARRAY_BINDING even when
    // script no longer holds a reference. Other VAOs own their saved buffer
    // bindings only while their wrappers are reachable.
    fn collect_arrays(&mut self) -> Option<usize> {
        let mut free = None;
        for i in 0..self.arrays.0.len() {
            if self.vao != Some(i) && self.arrays.unreferenced(i) {
                self.arrays[i] = Vao::default();
                free = Some(i);
            }
        }
        free
    }

    fn create_array(&mut self, ctx: &mut Ctx, error: &mut i32) -> Js {
        if let Some(i) = self.collect_arrays() {
            let obj = instance(ctx, "WebGLVertexArrayObject")?;
            self.arrays.0[i].0 = obj.clone();
            Ok(obj)
        } else {
            self.arrays
                .add(ctx, "WebGLVertexArrayObject", Vao::default(), error)
        }
    }

    pub(super) fn discard(&self) -> bool {
        self.tf.discard
    }
    pub(super) fn set_discard(&mut self, on: bool) {
        self.tf.discard = on
    }
    pub(super) fn pack(&self) -> Option<usize> {
        self.extra[2]
    }
    pub(super) fn unpack(&self) -> Option<usize> {
        self.extra[3]
    }
    pub(super) fn binding(&mut self, target: i32) -> Option<&mut Option<usize>> {
        Some(match target {
            UNIFORM_BUFFER => &mut self.uniform,
            COPY_READ_BUFFER => &mut self.extra[0],
            COPY_WRITE_BUFFER => &mut self.extra[1],
            PIXEL_PACK_BUFFER => &mut self.extra[2],
            PIXEL_UNPACK_BUFFER => &mut self.extra[3],
            TRANSFORM_FEEDBACK_BUFFER => &mut self.extra[4],
            _ => return None,
        })
    }
}
impl<T> Pool<T> {
    pub(super) fn value(&self, index: Option<usize>) -> Value {
        index.map_or(Null, |i| self.0[i].0.clone())
    }
}
// Lumen does not expose raw pointers into shared storage. Intrinsic
// getters identify the view without consulting script-visible properties.
pub(super) fn pixel_view(ctx: &mut Ctx, view: &Value) -> Js<Option<(u8, usize)>> {
    if let Some((kind, len, _)) = ctx.typed_array_raw(view) {
        // Float16Array also uses the byte-view code in Lumen's raw API.
        if kind != 1 {
            return Ok(Some((kind, len)));
        }
    }
    let tag = ctx.invoke(collections::root(ctx, "webgl.typed.tag"), view.clone(), &[])?;
    let Value::Str(tag) = tag else {
        return Ok(None);
    };
    let kind = match &*tag {
        "Int8Array" => 0,
        "Uint8Array" => 1,
        "Uint8ClampedArray" => 2,
        "Int16Array" => 3,
        "Uint16Array" => 4,
        "Int32Array" => 5,
        "Uint32Array" => 6,
        "Float32Array" => 7,
        _ => return Ok(None),
    };
    let len = ctx
        .invoke(
            collections::root(ctx, "webgl.typed.bytes"),
            view.clone(),
            &[],
        )?
        .as_num_opt()
        .unwrap_or_default() as usize;
    Ok(Some((kind, len)))
}

pub(super) fn is_view(ctx: &mut Ctx, value: &Value) -> Js<bool> {
    Ok(ctx
        .invoke(
            collections::root(ctx, "clone.view"),
            Undefined,
            std::slice::from_ref(value),
        )?
        .boolean_value(ctx))
}

// Use saved intrinsics for byte windows. The caller checks the range against
// the original view, which can be much smaller than its backing store.
fn byte_window(ctx: &mut Ctx, view: &Value, offset: usize, len: usize) -> Js {
    let buffer = ctx.invoke(
        collections::root(ctx, "webgl.typed.buffer"),
        view.clone(),
        &[],
    )?;
    let base = ctx
        .invoke(
            collections::root(ctx, "webgl.typed.offset"),
            view.clone(),
            &[],
        )?
        .as_num_opt()
        .unwrap_or_default();
    ctx.construct_value(
        collections::root(ctx, "buffers.u8"),
        &[buffer, Num(base + offset as f64), Num(len as f64)],
    )
}

// Snapshot only the requested bytes, even for a multi-gigabyte Wasm heap.
pub(super) fn read_view(
    ctx: &mut Ctx,
    view: &Value,
    range: std::ops::Range<usize>,
) -> Js<Option<Vec<u8>>> {
    if range.start == 0
        && ctx
            .typed_array_raw(view)
            .is_some_and(|(_, len, _)| len == range.end)
    {
        return Ok(ctx.typed_array_bytes(view));
    }
    let window = byte_window(ctx, view, range.start, range.len())?;
    Ok(ctx.typed_array_bytes(&window))
}

// Pack padding can be live shared memory. Never overwrite bytes outside
// the requested range with a snapshot of the entire view.
pub(super) fn write_view(ctx: &mut Ctx, dest: &Value, offset: usize, data: &[u8]) -> Js<bool> {
    if data.is_empty() {
        return Ok(true);
    }
    if offset == 0 {
        return Ok(ctx.typed_array_set_bytes(dest, data));
    }
    let target = byte_window(ctx, dest, offset, data.len())?;
    Ok(ctx.typed_array_set_bytes(&target, data))
}

fn pixel_bytes(
    ctx: &mut Ctx,
    src: &Value,
    transfer: formats::Transfer,
    offset: usize,
    required: usize,
) -> Js<Option<Vec<u8>>> {
    let Some((kind, len)) = pixel_view(ctx, src)? else {
        return Ok(None);
    };
    let Some(start) = offset.checked_mul(transfer.width) else {
        return Ok(None);
    };
    if !transfer.accepts(kind) || start > len || required > len - start {
        return Ok(None);
    }
    read_view(ctx, src, start..start + required)
}

// Preserve typed arrays so srcOffset counts elements. DataView offsets
// count bytes. Invoke saved intrinsic getters to ignore shadow properties.
pub(super) fn buffer_view(ctx: &mut Ctx, value: &Value, raw: bool) -> Js<Option<Value>> {
    if ctx.typed_array_raw(value).is_some() {
        return Ok(Some(value.clone()));
    }
    let args = if raw && (ctx.is_array_buffer(value) || ctx.shared_buffer_handle(value).is_some()) {
        vec![value.clone()]
    } else if is_view(ctx, value)? {
        let Ok(buffer) = ctx.invoke(
            collections::root(ctx, "webgl.view.buffer"),
            value.clone(),
            &[],
        ) else {
            // Shared typed arrays do not expose a raw pointer.
            return Ok(Some(value.clone()));
        };
        let mut args = vec![buffer];
        for key in ["webgl.view.offset", "webgl.view.length"] {
            args.push(ctx.invoke(collections::root(ctx, key), value.clone(), &[])?);
        }
        args
    } else {
        return Ok(None);
    };
    Ok(Some(ctx.construct_value(
        collections::root(ctx, "buffers.u8"),
        &args,
    )?))
}

// Web IDL view offsets are unsigned long long. Converting through GLuint
// would turn an out-of-bounds offset of 2^32 into a valid zero offset.
// Saturation on narrower hosts still leaves oversized offsets out of range.
pub(super) fn view_offset(value: f64) -> usize {
    value.trunc().rem_euclid(18_446_744_073_709_551_616.) as usize
}

// WebGL 2 overloads count elements in the view and bytes in GPU storage.
// Do all script conversions before reading native lengths, since conversion
// can detach or resize the backing ArrayBuffer.
pub(super) fn view_range(
    ctx: &mut Ctx,
    view: &Value,
    args: &[Value],
) -> Js<Option<std::ops::Range<usize>>> {
    let offset = view_offset(ctx.coerce_number(arg(args, 0))?);
    let length = int(ctx.coerce_number(arg(args, 1))?) as u32 as usize;
    let (len, width) =
        if let Some((kind, len, _)) = ctx.typed_array_raw(view).filter(|(kind, _, _)| *kind != 1) {
            (
                len,
                match kind {
                    0..=2 => 1,
                    3 | 4 => 2,
                    5..=7 => 4,
                    _ => 8,
                },
            )
        } else {
            let mut length = |key| {
                ctx.invoke(collections::root(ctx, key), view.clone(), &[])
                    .map(|v| v.as_num_opt().unwrap_or(0.) as usize)
            };
            let bytes = length("webgl.typed.bytes")?;
            let elements = length("webgl.typed.length")?;
            (bytes, bytes.checked_div(elements).unwrap_or(1).max(1))
        };
    if offset > len / width {
        return Ok(None);
    }
    let start = offset * width;
    if length > (len - start) / width {
        return Ok(None);
    }
    let end = if length == 0 {
        len
    } else {
        start + length * width
    };
    Ok((end - start <= MAX_BYTES).then_some(start..end))
}
impl Gl {
    // Keep every binding queryable, including the bindings held by inactive
    // VAOs and feedback objects. An unbound buffer survives via its JS owner.
    pub(super) fn collect_buffers(&mut self) -> Option<usize> {
        let mut retained = [false; 1024];
        let mut mark = |id: Option<usize>| {
            if let Some(i) = id {
                retained[i] = true
            }
        };
        mark(self.array);
        mark(self.element);
        for attr in self.attrs {
            mark(attr.buffer)
        }
        if let Some(v) = &mut self.v2 {
            v.collect_arrays();
            mark(v.uniform);
            for id in v.extra {
                mark(id)
            }
            for r in v.bindings.iter().chain(&v.feedback).flatten() {
                mark(Some(r.buffer))
            }
            for id in v.tf.retained_buffers() {
                mark(Some(id))
            }
            for vao in std::iter::once(&v.default)
                .chain(v.arrays.0.iter().map(|(_, vao)| vao))
                .filter(|vao| !vao.deleted)
            {
                mark(vao.element);
                for attr in &vao.attrs {
                    mark(attr.buffer)
                }
            }
        }
        let mut free = None;
        for (i, (wrapper, buf)) in self.buffers.0.iter_mut().enumerate() {
            if retained[i] {
                continue;
            }
            *wrapper = Undefined;
            if buf.owner().and_then(WeakObject::upgrade).is_none() {
                buf.bytes = Vec::new();
                free = Some(i);
            } else if buf.deleted {
                buf.bytes = Vec::new();
            }
        }
        free
    }

    pub(super) fn create_buffer(&mut self, ctx: &mut Ctx) -> Js {
        let free = self.collect_buffers();
        let slot = free.unwrap_or(self.buffers.0.len());
        let obj = if free.is_some() {
            let obj = instance(ctx, "WebGLBuffer")?;
            self.buffers.0[slot] = (obj.clone(), Buffer::default());
            obj
        } else {
            self.buffers
                .add(ctx, "WebGLBuffer", Buffer::default(), &mut self.error)?
        };
        if !matches!(obj, Null) {
            self.buffers[slot].owner = WeakObject::new(&obj)
        }
        Ok(obj)
    }
    fn bind_array(&mut self, next: Option<usize>) {
        let state = self.v2.as_mut().unwrap();
        let mut swap = |vao: &mut Vao| {
            std::mem::swap(&mut self.attrs, &mut vao.attrs);
            std::mem::swap(&mut self.element, &mut vao.element);
        };
        swap(match state.vao {
            Some(i) => &mut state.arrays[i],
            None => &mut state.default,
        });
        state.vao = next;
        swap(match next {
            Some(i) => {
                state.arrays[i].bound = true;
                &mut state.arrays[i]
            }
            None => &mut state.default,
        });
    }
    pub(super) fn parameter2(&mut self, key: i32) -> Js {
        if let Some(v) = self.surface.tests.parameter(key) {
            return Ok(v);
        }
        let v = self.v2.as_ref().unwrap();
        Ok(match key {
            ARRAY_BUFFER_BINDING => self.buffers.value(self.array),
            ELEMENT_ARRAY_BUFFER_BINDING => self.buffers.value(self.element),
            VERTEX_ARRAY_BINDING => v.arrays.value(v.vao),
            COPY_READ_BUFFER_BINDING => self.buffers.value(v.extra[0]),
            COPY_WRITE_BUFFER_BINDING => self.buffers.value(v.extra[1]),
            PIXEL_PACK_BUFFER_BINDING => self.buffers.value(v.extra[2]),
            PIXEL_UNPACK_BUFFER_BINDING => self.buffers.value(v.extra[3]),
            TRANSFORM_FEEDBACK_BUFFER_BINDING => self.buffers.value(v.extra[4]),
            UNIFORM_BUFFER_BINDING => self.buffers.value(v.uniform),
            UNIFORM_BUFFER_OFFSET_ALIGNMENT => Num(16.),
            MAX_UNIFORM_BUFFER_BINDINGS => Num(v.bindings.len() as f64),
            MAX_UNIFORM_BLOCK_SIZE => Num(shader::BLOCK_BYTES as f64),
            0x8dfb | 0x8dfd => Num((shader::UNIFORM_COMPONENTS / 4) as f64), // vertex and fragment uniform vectors
            0x8d6b => Num(u32::MAX as f64),
            0x80e8 | 0x80e9 => Num(65535.),
            0x8b49 | 0x8b4a => Num(shader::UNIFORM_COMPONENTS as f64), // uniform components per stage
            0x8a2b | 0x8a2d => Num(shader::STAGE_BLOCKS as f64),       // uniform blocks per stage
            0x8a2e => Num((2 * shader::STAGE_BLOCKS) as f64),
            0x8a31 | 0x8a33 => Num(shader::COMBINED_COMPONENTS as f64),
            0x8dfc => Num(shader::MAX_VARYINGS as f64),
            0x8b4b | 0x9122 | 0x9125 => Num((shader::MAX_VARYINGS * 4) as f64),
            0x8b4c | MAX_TEXTURE_IMAGE_UNITS => Num(shader::STAGE_UNITS as f64),
            0x9247 | 0x9111 => Num(0.),
            0x8e25 => v.tf.binding(),
            0x8e24 => Bool(v.tf.active()),
            0x8e23 => Bool(v.tf.paused()),
            0x8c89 => Bool(v.tf.discard),
            0x8c8b => Num(feedback::MAX_SEPARATE_ATTRIBS as f64),
            0x8c80 | 0x8c8a => Num(feedback::MAX_COMPONENTS as f64),
            MAX_SAMPLES => Num(4.),
            0x84fd => Num(MAX_LOD_BIAS.into()),
            0x8904 => Num(-8.),
            0x8905 => Num(7.),
            SAMPLES => Num(if v.images.draw.is_some() {
                v.images.sample_count(v.images.draw)
            } else {
                self.surface.sample_count()
            } as f64),
            SAMPLE_BUFFERS => Num(
                if v.images.sample_count(v.images.draw) > 0
                    || v.images.draw.is_none() && !self.surface.extra.is_empty()
                {
                    1.
                } else {
                    0.
                },
            ),
            MAX_RENDERBUFFER_SIZE | MAX_TEXTURE_SIZE => Num(4096.),
            ACTIVE_TEXTURE => Num((TEXTURE0 + v.images.active as i32).into()),
            MAX_COMBINED_TEXTURE_IMAGE_UNITS => Num(shader::COMBINED_UNITS as f64),
            IMPLEMENTATION_COLOR_READ_FORMAT => {
                Num(if self.read_surface().is_some_and(|s| s.class.integer()) {
                    RGBA_INTEGER
                } else {
                    RGBA
                } as f64)
            }
            IMPLEMENTATION_COLOR_READ_TYPE => Num(self
                .read_surface()
                .map_or(UNSIGNED_BYTE, |s| s.class.read_type())
                .into()),
            CURRENT_PROGRAM => self.programs.value(self.current),
            DEPTH_CLEAR_VALUE => Num(self.surface.clear_depth.into()),
            BLEND => Bool(self.surface.blend.enabled),
            BLEND_EQUATION_RGB => Num(self.surface.blend.equations[0].into()),
            BLEND_EQUATION_ALPHA => Num(self.surface.blend.equations[1].into()),
            BLEND_SRC_RGB => Num(self.surface.blend.factors[0].into()),
            BLEND_DST_RGB => Num(self.surface.blend.factors[1].into()),
            BLEND_SRC_ALPHA => Num(self.surface.blend.factors[2].into()),
            BLEND_DST_ALPHA => Num(self.surface.blend.factors[3].into()),
            PACK_ALIGNMENT => Num(v.pack_params.alignment.unwrap_or(4) as f64),
            PACK_ROW_LENGTH => Num(v.pack_params.row_length as f64),
            PACK_SKIP_ROWS => Num(v.pack_params.skip_rows as f64),
            PACK_SKIP_PIXELS => Num(v.pack_params.skip_pixels as f64),
            UNPACK_ALIGNMENT => Num(v.unpack_params.alignment.unwrap_or(4) as f64),
            UNPACK_ROW_LENGTH => Num(v.unpack_params.row_length as f64),
            UNPACK_SKIP_ROWS => Num(v.unpack_params.skip_rows as f64),
            UNPACK_SKIP_PIXELS => Num(v.unpack_params.skip_pixels as f64),
            UNPACK_IMAGE_HEIGHT => Num(v.image_height as f64),
            UNPACK_SKIP_IMAGES => Num(v.skip_images as f64),
            UNPACK_FLIP_Y_WEBGL => Bool(v.images.flip),
            UNPACK_PREMULTIPLY_ALPHA_WEBGL => Bool(v.images.premultiply),
            UNPACK_COLORSPACE_CONVERSION_WEBGL => Num(if v.images.raw_colors {
                NONE
            } else {
                BROWSER_DEFAULT_WEBGL
            } as f64),
            MAX_CUBE_MAP_TEXTURE_SIZE => Num(4096.),
            MAX_ARRAY_TEXTURE_LAYERS => Num(ARRAY_LAYERS.into()),
            MAX_3D_TEXTURE_SIZE => Num(VOLUME_SIDE.into()),
            TEXTURE_BINDING_3D => v.images.textures.value(v.images.bound(TEXTURE_3D)),
            TEXTURE_BINDING_2D_ARRAY => v.images.textures.value(v.images.bound(TEXTURE_2D_ARRAY)),
            TEXTURE_BINDING_CUBE_MAP => v.images.textures.value(v.images.bound(TEXTURE_CUBE_MAP)),
            SAMPLER_BINDING => v.images.sampler_binding(),
            TEXTURE_BINDING_2D => v.images.textures.value(v.images.texture),
            RENDERBUFFER_BINDING => v.images.renderbuffers.value(v.images.renderbuffer),
            MAX_COLOR_ATTACHMENTS | MAX_DRAW_BUFFERS => Num(4.),
            READ_BUFFER => Num(v.images.read_mode().into()),
            DRAW_BUFFER0..=DRAW_BUFFER3 => {
                Num(v.images.draw_mode((key - DRAW_BUFFER0) as usize).into())
            }
            READ_FRAMEBUFFER_BINDING => v.images.frames.value(v.images.read),
            DRAW_FRAMEBUFFER_BINDING => v.images.frames.value(v.images.draw),
            _ => {
                self.fail(INVALID_ENUM)?;
                Null
            }
        })
    }
    pub(super) fn call2(&mut self, ctx: &mut Ctx, op: &str, args: &[Value]) -> Js {
        let a = arg(args, 0);
        let b = arg(args, 1);
        let c = arg(args, 2);
        let n = |ctx: &mut Ctx, i| ctx.coerce_number(arg(args, i)).map(int);
        let state = self.v2.as_mut().unwrap();
        match op {
            "createQuery" | "isQuery" | "deleteQuery" | "beginQuery" | "endQuery" | "getQuery"
            | "getQueryParameter" | "fenceSync" | "isSync" | "deleteSync" | "waitSync"
            | "clientWaitSync" | "getSyncParameter" => return self.query_call(ctx, op, args),
            "createTransformFeedback"
            | "isTransformFeedback"
            | "deleteTransformFeedback"
            | "bindTransformFeedback"
            | "beginTransformFeedback"
            | "endTransformFeedback"
            | "pauseTransformFeedback"
            | "resumeTransformFeedback"
            | "getTransformFeedbackVarying"
            | "transformFeedbackVaryings" => return self.feedback_call(ctx, op, args),
            "hint" => {
                let index = match n(ctx, 0)? {
                    0x8192 => 0,
                    0x8b8b => 1,
                    _ => return self.fail(INVALID_ENUM),
                };
                let mode = n(ctx, 1)?;
                if !(0x1100..=0x1102).contains(&mode) {
                    return self.fail(INVALID_ENUM);
                }
                self.surface.tests.hints[index] = mode;
            }
            "lineWidth" => {
                let width = ctx.coerce_number(a)? as f32;
                if width <= 0. || width.is_nan() {
                    return self.fail(INVALID_VALUE);
                }
                // Rasterization clamps to the supported range [1,1].
                self.surface.tests.line_width = width;
            }
            "polygonOffset" => self.surface.tests.offset = values(ctx, args)?.map(|v| v as f32),
            "sampleCoverage" => {
                self.surface.tests.coverage = ctx.coerce_number(a)?.clamp(0., 1.) as f32;
                self.surface.tests.invert = b.boolean_value(ctx)
            }
            "compressedTexImage2D"
            | "compressedTexImage3D"
            | "compressedTexSubImage2D"
            | "compressedTexSubImage3D" => return self.compressed_upload(ctx, op, args),
            "isEnabled" => {
                return match n(ctx, 0)? {
                    0x8c89 => Ok(Bool(state.tf.discard)),
                    0x0bd0 => Ok(Bool(self.surface.tests.dither)),
                    0x809e => Ok(Bool(self.surface.tests.alpha_coverage)),
                    0x80a0 => Ok(Bool(self.surface.tests.coverage_enabled)),
                    0x8037 => Ok(Bool(self.surface.tests.offset_enabled)),
                    CULL_FACE => Ok(Bool(self.surface.tests.cull)),
                    STENCIL_TEST => Ok(Bool(self.surface.tests.stencil)),
                    BLEND => Ok(Bool(self.surface.blend.enabled)),
                    bindings::DEPTH_TEST => Ok(Bool(self.surface.depth_test)),
                    bindings::SCISSOR_TEST => Ok(Bool(self.surface.scissor.is_some())),
                    _ => {
                        self.fail(INVALID_ENUM)?;
                        Ok(Bool(false))
                    }
                }
            }
            "colorMask" => {
                self.surface.tests.color_mask =
                    std::array::from_fn(|i| arg(args, i).boolean_value(ctx))
            }
            "cullFace"
            | "depthFunc"
            | "depthMask"
            | "depthRange"
            | "frontFace"
            | "clearStencil"
            | "stencilFunc"
            | "stencilFuncSeparate"
            | "stencilMask"
            | "stencilMaskSeparate"
            | "stencilOp"
            | "stencilOpSeparate" => return self.test_state(ctx, op, args),
            "blendColor" => {
                self.surface.blend.constant = values(ctx, args)?.map(|x| x.clamp(0., 1.) as f32)
            }
            "blendEquation" | "blendEquationSeparate" => {
                let rgb = n(ctx, 0)?;
                let alpha = if op == "blendEquation" {
                    rgb
                } else {
                    n(ctx, 1)?
                };
                if ![rgb, alpha].into_iter().all(|x| {
                    matches!(
                        x,
                        FUNC_ADD | FUNC_SUBTRACT | FUNC_REVERSE_SUBTRACT | MIN | MAX
                    )
                }) {
                    return self.fail(INVALID_ENUM);
                }
                self.surface.blend.equations = [rgb, alpha];
            }
            "blendFunc" | "blendFuncSeparate" => {
                let factors = if op == "blendFunc" {
                    let [src, dst] = values(ctx, args)?.map(int);
                    [src, dst, src, dst]
                } else {
                    values(ctx, args)?.map(int)
                };
                if !factors.into_iter().all(|x|matches!(x,ZERO|ONE|SRC_COLOR..=SRC_ALPHA_SATURATE|CONSTANT_COLOR..=ONE_MINUS_CONSTANT_ALPHA)){
                    return self.fail(INVALID_ENUM)
                }
                if matches!(factors[0], CONSTANT_COLOR | ONE_MINUS_CONSTANT_COLOR)
                    && matches!(factors[1], CONSTANT_ALPHA | ONE_MINUS_CONSTANT_ALPHA)
                    || matches!(factors[1], CONSTANT_COLOR | ONE_MINUS_CONSTANT_COLOR)
                        && matches!(factors[0], CONSTANT_ALPHA | ONE_MINUS_CONSTANT_ALPHA)
                {
                    return self.fail(INVALID_OPERATION);
                }
                self.surface.blend.factors = factors;
            }
            "bindAttribLocation" => {
                let Some(i) = self.programs.find(ctx, a).filter(|&i| self.program_live(i)) else {
                    return self.fail(INVALID_OPERATION);
                };
                let index = n(ctx, 1)? as usize;
                if index >= MAX_ATTRIBUTES {
                    return self.fail(INVALID_VALUE);
                }
                let name = ctx.coerce_string(c)?;
                if name.starts_with("gl_")
                    || name.starts_with("webgl_")
                    || name.starts_with("_webgl_")
                {
                    return self.fail(INVALID_OPERATION);
                }
                if !valid_glsl_name(&name) {
                    return self.fail(INVALID_VALUE);
                }
                if self.programs[i].bindings.len() >= 1024 {
                    return self.fail(OUT_OF_MEMORY);
                }
                self.programs[i].bindings.insert(name.to_string(), index);
            }
            "isShader" | "deleteShader" | "getShaderSource" => {
                let id = self.shaders.find(ctx, a);
                if op == "isShader" {
                    return Ok(Bool(id.is_some_and(|i| self.shader_live(i))));
                }
                if let Some(i) = id {
                    if op == "getShaderSource" {
                        if !self.shader_live(i) {
                            return self.fail(INVALID_VALUE);
                        }
                        return Ok(Value::str(&self.shaders[i].source));
                    }
                    self.shaders[i].deleted = true;
                    self.release_shader(i);
                } else if !matches!(a, Null) {
                    return self.fail(INVALID_OPERATION);
                }
            }
            "isProgram" | "deleteProgram" => {
                let id = self.programs.find(ctx, a);
                if op == "isProgram" {
                    return Ok(Bool(id.is_some_and(|i| self.program_live(i))));
                }
                if let Some(i) = id {
                    self.programs[i].deleted = true;
                    self.release_program(i)
                } else if !matches!(a, Null) {
                    return self.fail(INVALID_OPERATION);
                }
            }
            "isBuffer" | "deleteBuffer" => {
                let id = self.buffers.locate(ctx, a);
                if op == "isBuffer" {
                    return Ok(Bool(id.is_some_and(|i| {
                        self.buffers[i].target.is_some() && !self.buffers[i].deleted
                    })));
                }
                if let Some(i) = id {
                    // A second deletion must not detach the buffer from a
                    // VAO which was unbound during the original deletion.
                    if self.buffers[i].deleted {
                        return Ok(Undefined);
                    }
                    self.buffers[i].deleted = true;
                    if self.array == id {
                        self.array = None
                    }
                    if self.element == id {
                        self.element = None
                    }
                    for attr in &mut self.attrs {
                        if attr.buffer == id {
                            attr.buffer = None
                        }
                    }
                    if state.uniform == id {
                        state.uniform = None
                    }
                    for slot in &mut state.extra {
                        if *slot == id {
                            *slot = None
                        }
                    }
                    for slot in state.bindings.iter_mut().chain(&mut state.feedback) {
                        if slot.is_some_and(|r| r.buffer == i) {
                            *slot = None
                        }
                    }
                } else if !matches!(a, Null) {
                    return self.fail(INVALID_OPERATION);
                }
            }
            "isContextLost" => return Ok(Bool(false)),
            "createVertexArray" => return state.create_array(ctx, &mut self.error),
            "bindVertexArray" | "deleteVertexArray" | "isVertexArray" => {
                let id = state
                    .arrays
                    .find(ctx, a)
                    .filter(|&i| !state.arrays[i].deleted);
                if op == "isVertexArray" {
                    return Ok(Bool(id.is_some_and(|i| state.arrays[i].bound)));
                }
                if matches!(a, Null) {
                    if op == "bindVertexArray" {
                        self.bind_array(None)
                    }
                } else if let Some(i) = id {
                    if op == "bindVertexArray" {
                        self.bind_array(id)
                    } else {
                        state.arrays[i].deleted = true;
                        if state.vao == id {
                            self.bind_array(None)
                        }
                    }
                } else if op != "deleteVertexArray" || state.arrays.find(ctx, a).is_none() {
                    return self.fail(INVALID_OPERATION);
                }
            }
            // The software renderer executes all commands synchronously.
            "finish" | "flush" => return Ok(Undefined),
            "getShaderPrecisionFormat" => {
                if !matches!(
                    n(ctx, 0)?,
                    bindings::VERTEX_SHADER | bindings::FRAGMENT_SHADER
                ) {
                    return self.fail(INVALID_ENUM);
                }
                let (min, max, bits) = match n(ctx, 1)? {
                    0x8df0..=0x8df2 => (127., 127., 23.),
                    0x8df3..=0x8df5 => (31., 30., 0.),
                    _ => return self.fail(INVALID_ENUM),
                };
                return query_result(
                    ctx,
                    "WebGLShaderPrecisionFormat",
                    [Num(min), Num(max), Num(bits)],
                );
            }
            op if op.starts_with("vertexAttrib") && op != "vertexAttribDivisor" => {
                let i = n(ctx, 0)? as usize;
                if i >= MAX_ATTRIBUTES {
                    return self.fail(INVALID_VALUE);
                }
                let integer = op.starts_with("vertexAttribI").then_some(op.contains("ui"));
                let width = if integer.is_some() {
                    4
                } else {
                    usize::from(op.as_bytes()[12] - b'0')
                };
                let view = op.ends_with('v');
                if view && list_length(ctx, b)? < width {
                    return self.fail(INVALID_VALUE);
                }
                let mut value = [0., 0., 0., 1.];
                for (k, v) in value.iter_mut().enumerate().take(width) {
                    let x = if view {
                        let element = ctx.member_get(b, &k.to_string())?;
                        ctx.coerce_number(&element)?
                    } else {
                        ctx.coerce_number(arg(args, k + 1))?
                    };
                    *v = match integer {
                        None => x as f32 as f64,
                        Some(false) => int(x) as f64,
                        Some(true) => int(x) as u32 as f64,
                    };
                }
                self.constant_types[i] = integer;
                self.constants[i] = value;
            }
            "vertexAttribDivisor" | "getVertexAttrib" | "getVertexAttribOffset" => {
                let i = n(ctx, 0)? as usize;
                let Some(attr) = self.attrs.get_mut(i) else {
                    return self.fail(INVALID_VALUE);
                };
                let key = n(ctx, 1)?;
                if op == "getVertexAttribOffset" {
                    if key != VERTEX_ATTRIB_ARRAY_POINTER {
                        return self.fail(INVALID_ENUM);
                    }
                    return Ok(Num(attr.offset as f64));
                }
                if op == "vertexAttribDivisor" {
                    attr.divisor = key as u32 as usize
                } else {
                    return match key {
                        CURRENT_VERTEX_ATTRIB => {
                            let ctor = global(
                                ctx,
                                match self.constant_types[i] {
                                    Some(true) => "Uint32Array",
                                    Some(false) => "Int32Array",
                                    None => "Float32Array",
                                },
                            )?;
                            let data = array(ctx, self.constants[i]);
                            ctx.construct_value(ctor, &[data])
                        }
                        VERTEX_ATTRIB_ARRAY_INTEGER => Ok(Bool(attr.integer.is_some())),
                        VERTEX_ATTRIB_ARRAY_NORMALIZED => Ok(Bool(attr.normalized)),
                        VERTEX_ATTRIB_ARRAY_TYPE => Ok(Num(if attr.format == 0 {
                            bindings::FLOAT
                        } else {
                            attr.format
                        } as f64)),
                        VERTEX_ATTRIB_ARRAY_SIZE => Ok(Num(if attr.components == 0 {
                            4.
                        } else {
                            attr.components as f64
                        })),
                        VERTEX_ATTRIB_ARRAY_STRIDE => Ok(Num(attr.raw_stride.into())),
                        VERTEX_ATTRIB_ARRAY_DIVISOR => Ok(Num(attr.divisor as f64)),
                        VERTEX_ATTRIB_ARRAY_ENABLED => Ok(Bool(attr.enabled)),
                        VERTEX_ATTRIB_ARRAY_BUFFER_BINDING => Ok(self.buffers.value(attr.buffer)),
                        _ => self.fail(INVALID_ENUM),
                    };
                }
            }
            "getUniformIndices" | "getActiveUniforms" => {
                let Some(i) = self.programs.find(ctx, a).filter(|&i| self.program_live(i)) else {
                    return self.fail(INVALID_OPERATION);
                };
                let Some(p) = self.programs[i].linked.as_ref() else {
                    return self.fail(INVALID_OPERATION);
                };
                let count = ctx.member_get(b, "length")?.as_num_opt().unwrap_or(0.) as usize;
                if count > 16384 {
                    return self.fail(INVALID_VALUE);
                }
                let members: Vec<_> = p.block_members().collect();
                let mut result = Vec::with_capacity(count);
                let key = if op == "getActiveUniforms" {
                    let key = n(ctx, 2)?;
                    if !matches!(
                        key,
                        UNIFORM_OFFSET | UNIFORM_SIZE | UNIFORM_BLOCK_INDEX | UNIFORM_TYPE | 0x8a3c
                            ..=0x8a3e
                    ) {
                        return self.fail(INVALID_ENUM);
                    }
                    key
                } else {
                    0
                };
                for i in 0..count {
                    let value = ctx.member_get(b, &i.to_string())?;
                    if op == "getUniformIndices" {
                        let name = ctx.coerce_string(&value)?;
                        result.push(Num(members
                            .iter()
                            .position(|(_, m)| {
                                m.name == *name
                                    || m.array_stride != 0
                                        && m.name.strip_suffix("[0]") == Some(&*name)
                            })
                            .or_else(|| {
                                p.reflected_uniforms()
                                    .position(|u| u.element(&name) == Some(0))
                                    .map(|j| j + members.len())
                            })
                            .map_or(u32::MAX as f64, |j| j as f64)));
                    } else {
                        let index = int(ctx.coerce_number(&value)?) as usize;
                        let (block, offset, ty, size) =
                            if let Some(&(block, m)) = members.get(index) {
                                (block as i32, m.offset as i32, m.gl_type, m.count as i32)
                            } else if let Some(u) = p.reflected_uniform(index - members.len()) {
                                (-1, -1, u.gl_type, u.count as i32)
                            } else {
                                return self.fail(INVALID_VALUE);
                            };
                        result.push(match key {
                            UNIFORM_OFFSET => Num(offset.into()),
                            UNIFORM_SIZE => Num(size.into()),
                            UNIFORM_BLOCK_INDEX => Num(block.into()),
                            UNIFORM_TYPE => Num(ty.into()),
                            0x8a3c | 0x8a3d => Num(members.get(index).map_or(-1., |(_, m)| {
                                if key == 0x8a3c {
                                    m.array_stride as f64
                                } else {
                                    m.matrix_stride as f64
                                }
                            })),
                            0x8a3e => Bool(
                                members
                                    .get(index)
                                    .is_some_and(|(_, m)| m.matrix_stride != 0 && m.row_major),
                            ),
                            _ => return self.fail(INVALID_ENUM),
                        });
                    }
                }
                return Ok(ctx.make_array(result));
            }
            "getUniformBlockIndex"
            | "uniformBlockBinding"
            | "getActiveUniformBlockParameter"
            | "getActiveUniformBlockName" => {
                let Some(i) = self
                    .programs
                    .find(ctx, a)
                    .filter(|&i| !self.programs[i].deleted || self.current == Some(i))
                else {
                    return self.fail(INVALID_OPERATION);
                };
                let Some(p) = self.programs[i].linked.as_mut().map(Rc::make_mut) else {
                    return self.fail(INVALID_OPERATION);
                };
                if op == "getUniformBlockIndex" {
                    let name = ctx.coerce_string(b)?;
                    return Ok(Num(p
                        .blocks
                        .iter()
                        .position(|block| block.name == *name)
                        .map_or(u32::MAX as f64, |i| i as f64)));
                }
                let block_index = n(ctx, 1)? as usize;
                let Some(block) = p.blocks.get(block_index) else {
                    return self.fail(INVALID_VALUE);
                };
                if op == "getActiveUniformBlockName" {
                    return Ok(Value::str(&block.name));
                }
                let k = n(ctx, 2)?;
                if op == "uniformBlockBinding" {
                    if k as usize >= state.bindings.len() {
                        return self.fail(INVALID_VALUE);
                    }
                    p.blocks[block_index].binding = k as usize;
                } else {
                    return match k {
                        UNIFORM_BLOCK_BINDING => Ok(Num(block.binding as f64)),
                        UNIFORM_BLOCK_ACTIVE_UNIFORMS => Ok(Num(block.members.len() as f64)),
                        UNIFORM_BLOCK_DATA_SIZE => Ok(Num(block.size as f64)),
                        0x8a43 => {
                            let first = block_index - block.instance_index;
                            let start = p.block_members().take_while(|(i, _)| *i < first).count();
                            let ids = ctx.make_array(
                                (start..start + block.members.len())
                                    .map(|i| Num(i as f64))
                                    .collect(),
                            );
                            let ctor = global(ctx, "Uint32Array")?;
                            ctx.construct_value(ctor, &[ids])
                        }
                        0x8a44 | 0x8a46 => {
                            let stage = if k == 0x8a44 { &p.vertex } else { &p.fragment };
                            Ok(Bool(stage.blocks.iter().any(|b| b.name == block.name)))
                        }
                        _ => self.fail(INVALID_ENUM),
                    };
                }
            }
            "bindBufferBase" | "bindBufferRange" | "getIndexedParameter" => {
                let key = n(ctx, 0)?;
                let feedback = matches!(
                    key,
                    TRANSFORM_FEEDBACK_BUFFER
                        | TRANSFORM_FEEDBACK_BUFFER_BINDING
                        | TRANSFORM_FEEDBACK_BUFFER_START
                        | TRANSFORM_FEEDBACK_BUFFER_SIZE
                );
                let (slots, generic) = if feedback {
                    (&mut state.feedback[..], &mut state.extra[4])
                } else {
                    (&mut state.bindings[..], &mut state.uniform)
                };
                let Some(slot) = slots.get_mut(n(ctx, 1)? as usize) else {
                    return self.fail(INVALID_VALUE);
                };
                if op == "getIndexedParameter" {
                    return match key {
                        UNIFORM_BUFFER_BINDING | TRANSFORM_FEEDBACK_BUFFER_BINDING => {
                            Ok(self.buffers.value(slot.map(|r| r.buffer)))
                        }
                        UNIFORM_BUFFER_START | TRANSFORM_FEEDBACK_BUFFER_START => {
                            Ok(Num(slot.map_or(0, |r| r.start) as f64))
                        }
                        UNIFORM_BUFFER_SIZE | TRANSFORM_FEEDBACK_BUFFER_SIZE => {
                            Ok(Num(slot.and_then(|r| r.size).unwrap_or(0) as f64))
                        }
                        _ => self.fail(INVALID_ENUM),
                    };
                }
                if feedback && state.tf.active() {
                    return self.fail(INVALID_OPERATION);
                }
                if !matches!(key, UNIFORM_BUFFER | TRANSFORM_FEEDBACK_BUFFER) {
                    return self.fail(INVALID_ENUM);
                }
                if matches!(c, Null) {
                    *slot = None;
                    *generic = None;
                    return Ok(Undefined);
                }
                let Some(buffer) = self.buffers.locate(ctx, c) else {
                    return self.fail(INVALID_OPERATION);
                };
                if self.buffers[buffer].deleted || self.buffers[buffer].target == Some(0x8893) {
                    return self.fail(INVALID_OPERATION);
                }
                let (start, size) = if op == "bindBufferRange" {
                    let [start, size] = values(ctx, &args[3..])?.map(|x| x as i64);
                    if start < 0
                        || start % (if feedback { 4 } else { 16 }) != 0
                        || feedback && size % 4 != 0
                        || size <= 0
                        || start > i32::MAX as i64
                        || size > i32::MAX as i64
                    {
                        return self.fail(INVALID_VALUE);
                    }
                    (start as usize, Some(size as usize))
                } else {
                    (0, None)
                };
                self.buffers[buffer].target.get_or_insert(key);
                *generic = Some(buffer);
                *slot = Some(Range {
                    buffer,
                    start,
                    size,
                });
            }
            "drawRangeElements" => {
                let [start, end] = values(ctx, &args[1..])?.map(|v| int(v) as u32);
                if end < start {
                    return self.fail(INVALID_VALUE);
                }
                return self.call(
                    ctx,
                    "drawElements",
                    &[a.clone(), args[3].clone(), args[4].clone(), args[5].clone()],
                );
            }
            "copyBufferSubData" => {
                let mut ids = [0; 2];
                for (j, id) in ids.iter_mut().enumerate() {
                    let slot = match n(ctx, j)? {
                        bindings::ARRAY_BUFFER => self.array,
                        bindings::ELEMENT_ARRAY_BUFFER => self.element,
                        target => match state.binding(target) {
                            Some(slot) => *slot,
                            None => return self.fail(INVALID_ENUM),
                        },
                    };
                    let Some(buffer) = slot else {
                        return self.fail(INVALID_OPERATION);
                    };
                    *id = buffer;
                }
                let [src, dst] = ids;
                if self.locked_buffer(src) || self.locked_buffer(dst) {
                    return self.fail(INVALID_OPERATION);
                }
                let [read, write, size] = values(ctx, &args[2..])?.map(|x| x as i64);
                if [read, write, size]
                    .iter()
                    .any(|&v| v < 0 || v > MAX_BYTES as i64)
                {
                    return self.fail(INVALID_VALUE);
                }
                let (read, write, size) = (read as usize, write as usize, size as usize);
                if read + size > self.buffers[src].bytes.len()
                    || write + size > self.buffers[dst].bytes.len()
                    || src == dst && read.abs_diff(write) < size
                {
                    return self.fail(INVALID_VALUE);
                }
                let element =
                    |i: usize| self.buffers[i].target == Some(bindings::ELEMENT_ARRAY_BUFFER);
                if element(src) != element(dst) {
                    return self.fail(INVALID_OPERATION);
                }
                let bytes = self.buffers[src].bytes[read..read + size].to_vec();
                self.buffers[dst].bytes[write..write + size].copy_from_slice(&bytes);
            }
            "bufferSubData" | "getBufferSubData" => {
                let target = n(ctx, 0)?;
                let readback = op == "getBufferSubData";
                // This restriction follows the target, even if a paused
                // session belongs to a different transform feedback object.
                if readback && target == TRANSFORM_FEEDBACK_BUFFER && state.tf.any_active() {
                    return self.fail(INVALID_OPERATION);
                }
                let binding = match target {
                    0x8892 => self.array,
                    0x8893 => self.element,
                    target => match state.binding(target) {
                        Some(slot) => *slot,
                        None => return self.fail(INVALID_ENUM),
                    },
                };
                let Some(i) = binding else {
                    return self.fail(INVALID_OPERATION);
                };
                if self.locked_buffer(i) {
                    return self.fail(INVALID_OPERATION);
                }
                let offset = ctx.coerce_number(b)? as i64;
                let Some(view) = buffer_view(ctx, c, op == "bufferSubData" && args.len() == 3)?
                else {
                    return Err(exception(ctx, "TypeError", "Expected a buffer source"));
                };
                let c = &view;
                let Some(range) = view_range(ctx, c, &args[3..])? else {
                    return self.fail(INVALID_VALUE);
                };
                let len = range.len();
                if offset < 0 {
                    return self.fail(INVALID_VALUE);
                }
                if offset as u64 + len as u64 > self.buffers[i].bytes.len() as u64 {
                    return self.fail(if readback {
                        INVALID_OPERATION
                    } else {
                        INVALID_VALUE
                    });
                }
                let dst = &mut self.buffers[i].bytes[offset as usize..][..len];
                if readback {
                    if !write_view(ctx, c, range.start, dst)? {
                        return self.fail(INVALID_OPERATION);
                    }
                } else {
                    let Some(bytes) = read_view(ctx, c, range)? else {
                        return self.fail(INVALID_VALUE);
                    };
                    dst.copy_from_slice(&bytes)
                }
            }
            _ => return self.image_call(ctx, op, args),
        }
        Ok(Undefined)
    }
}

pub(super) fn uniform_data(gl: &Gl, p: &shader::Program) -> Option<[Vec<Color>; 2]> {
    let mut data = [Vec::new(), Vec::new()];
    for (out, stage) in data.iter_mut().zip([&p.vertex, &p.fragment]) {
        for block in &stage.blocks {
            let binding = p.blocks.iter().find(|b| b.name == block.name)?.binding;
            let range = gl.v2.as_ref()?.bindings[binding]?;
            let size = block.size;
            if range.size.is_some_and(|s| s < size) {
                return None;
            }
            let bytes = gl.buffers[range.buffer]
                .bytes
                .get(range.start..)?
                .get(..size)?;
            for v in bytes.as_chunks::<16>().0 {
                out.push(std::array::from_fn(|i| {
                    f32::from_ne_bytes(v[i * 4..i * 4 + 4].try_into().unwrap())
                }));
            }
        }
    }
    Some(data)
}

// A recognized color read pair that the current normalized framebuffer
// cannot provide generates INVALID_OPERATION, distinct from unknown enums.
pub(super) fn color_read_enums(format: i32, ty: i32) -> bool {
    matches!(
        format,
        ALPHA | RED | RG | RGB | RGBA | RED_INTEGER | RG_INTEGER | RGB_INTEGER | RGBA_INTEGER
    ) && matches!(
        ty,
        BYTE | UNSIGNED_BYTE
            | SHORT
            | bindings::UNSIGNED_SHORT
            | INT
            | bindings::UNSIGNED_INT
            | bindings::FLOAT
            | HALF_FLOAT
            | UNSIGNED_SHORT_4_4_4_4
            | UNSIGNED_SHORT_5_5_5_1
            | UNSIGNED_SHORT_5_6_5
            | UNSIGNED_INT_2_10_10_10_REV
            | UNSIGNED_INT_10F_11F_11F_REV
            | UNSIGNED_INT_5_9_9_9_REV
    )
}

#[derive(Clone, Copy)]
pub(super) struct Blend {
    pub(super) enabled: bool,
    pub(super) constant: Color,
    factors: [i32; 4],
    equations: [i32; 2],
}
impl Default for Blend {
    fn default() -> Self {
        Self {
            enabled: false,
            constant: [0.; 4],
            factors: [ONE, ZERO, ONE, ZERO],
            equations: [FUNC_ADD; 2],
        }
    }
}
impl Blend {
    pub(super) fn apply(self, src: Color, dst: Color) -> Color {
        std::array::from_fn(|i| {
            let factor = |mode| match mode {
                ZERO => 0.,
                ONE => 1.,
                SRC_COLOR => src[i],
                ONE_MINUS_SRC_COLOR => 1. - src[i],
                DST_COLOR => dst[i],
                ONE_MINUS_DST_COLOR => 1. - dst[i],
                SRC_ALPHA => src[3],
                ONE_MINUS_SRC_ALPHA => 1. - src[3],
                DST_ALPHA => dst[3],
                ONE_MINUS_DST_ALPHA => 1. - dst[3],
                CONSTANT_COLOR => self.constant[i],
                ONE_MINUS_CONSTANT_COLOR => 1. - self.constant[i],
                CONSTANT_ALPHA => self.constant[3],
                ONE_MINUS_CONSTANT_ALPHA => 1. - self.constant[3],
                SRC_ALPHA_SATURATE if i != 3 => src[3].min(1. - dst[3]),
                _ => 1.,
            };
            let channel = usize::from(i == 3);
            let a = src[i] * factor(self.factors[channel * 2]);
            let b = dst[i] * factor(self.factors[channel * 2 + 1]);
            match self.equations[channel] {
                MIN => src[i].min(dst[i]),
                MAX => src[i].max(dst[i]),
                FUNC_SUBTRACT => a - b,
                FUNC_REVERSE_SUBTRACT => b - a,
                _ => a + b,
            }
        })
    }
}

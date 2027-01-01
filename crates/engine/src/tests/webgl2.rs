use super::canvas_render_px;

#[test]
fn webgl2_deleted_buffer_stays_attached_to_other_arrays() {
    let (mut e, _) = canvas_render_px("<canvas></canvas>", "browser_webgl2_delete.html");
    assert_eq!(e.console_eval(r#"
        var gl=document.querySelector("canvas").getContext("webgl2");
        var buffer=gl.createBuffer(),first=gl.createVertexArray(),second=gl.createVertexArray();
        gl.bindBuffer(gl.ARRAY_BUFFER,buffer);
        for (const array of [first,second]) {
            gl.bindVertexArray(array);
            gl.vertexAttribIPointer(1,2,gl.INT,0,0);
        }
        gl.deleteBuffer(buffer);
        var key=gl.VERTEX_ATTRIB_ARRAY_BUFFER_BINDING;
        var detached=gl.getVertexAttrib(1,key)===null;
        gl.createBuffer();
        gl.bindVertexArray(first);
        gl.deleteBuffer(buffer);
        [detached,gl.getVertexAttrib(1,key)===buffer,gl.getVertexAttrib(1,gl.VERTEX_ATTRIB_ARRAY_INTEGER),gl.isBuffer(buffer),gl.getError()].join()
    "#),"true,true,true,false,0");
    assert_eq!(
        e.console_eval(
            r#"
        var kept=gl.createBuffer();
        gl.bindBuffer(gl.UNIFORM_BUFFER,kept);
        gl.bufferData(gl.UNIFORM_BUFFER,32,gl.STATIC_DRAW);
        gl.bindBuffer(gl.UNIFORM_BUFFER,null);
        for(let i=0;i<6;++i){
          const scratch=gl.createBuffer();
          gl.bindBuffer(gl.ARRAY_BUFFER,scratch);
          gl.bufferData(gl.ARRAY_BUFFER,4194304,gl.DYNAMIC_DRAW);
          gl.deleteBuffer(scratch);
        }
        gl.bindBuffer(gl.UNIFORM_BUFFER,kept);
        [gl.getBufferParameter(gl.UNIFORM_BUFFER,gl.BUFFER_SIZE),
         gl.getVertexAttrib(1,key)===buffer,gl.getError()].join()
    "#
        ),
        "32,true,0"
    );
}

#[test]
fn webgl2_pixel_store_padding_and_skips() {
    let (mut e, _) = canvas_render_px("<canvas></canvas>", "browser_webgl2_stride.html");
    assert_eq!(
        e.console_eval(
            r#"
        var g=document.querySelector("canvas").getContext("webgl2");
        var t=g.createTexture(), f=g.createFramebuffer();
        g.bindTexture(g.TEXTURE_2D,t);
        g.pixelStorei(g.UNPACK_ROW_LENGTH,2);
        g.pixelStorei(g.UNPACK_SKIP_PIXELS,1);
        g.texImage2D(g.TEXTURE_2D,0,g.R8,1,2,0,g.RED,g.UNSIGNED_BYTE,new Uint8Array([1,5,2,3,4,9]));
        g.bindFramebuffer(g.FRAMEBUFFER,f);
        g.framebufferTexture2D(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0,g.TEXTURE_2D,t,0);
        g.pixelStorei(g.PACK_ALIGNMENT,8);
        g.pixelStorei(g.PACK_SKIP_ROWS,1);
        var out=new Uint8Array(20).fill(7);
        g.readPixels(0,0,1,2,g.RGBA,g.UNSIGNED_BYTE,out);
        [out[7],out[8],out[11],out[12],out[16],out[19],g.getError()].join()
    "#
        ),
        "7,5,255,7,9,255,0"
    );
    assert_eq!(
        e.console_eval(
            r#"
        g.pixelStorei(g.PACK_ROW_LENGTH,2147483647);
        g.pixelStorei(g.PACK_SKIP_ROWS,2147483647);
        g.readPixels(0,0,1,2,g.RGBA,g.UNSIGNED_BYTE,out);
        g.getError()===g.INVALID_OPERATION
    "#
        ),
        "true"
    );
}

#[test]
fn webgl2_shared_readback_writes_only_packed_pixels_and_uses_intrinsic_views() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=2 height=2></canvas>",
        "browser_webgl2_shared_readback.html",
    );
    assert_eq!(
        e.console_eval(
            r#"
        const g=document.querySelector('canvas').getContext('webgl2',{antialias:false});
        g.clearColor(1,0,0,1);g.clear(g.COLOR_BUFFER_BIT);
        const all=new Uint8Array(new SharedArrayBuffer(64)),v=new Uint8Array(all.buffer,4,52);
        all.fill(33);
        for(const key of ['buffer','length','byteLength','byteOffset']){
            Object.defineProperty(v,key,{get(){throw Error(key);}});
        }
        Object.setPrototypeOf(v,null);
        g.pixelStorei(g.PACK_ROW_LENGTH,3);
        g.pixelStorei(g.PACK_SKIP_PIXELS,1);
        g.pixelStorei(g.PACK_SKIP_ROWS,1);
        g.readPixels(0,0,2,2,g.RGBA,g.UNSIGNED_BYTE,v,2);
        const ref=new Uint8Array(64);ref.fill(33);
        for(const i of [22,26,34,38])ref.set([255,0,0,255],i);
        const ok=g.getError();
        g.readPixels(0,0,2,2,g.RGBA,g.UNSIGNED_BYTE,v,17);
        const short=g.getError()===g.INVALID_OPERATION;
        g.readPixels(0,0,0,0,g.RGBA,g.UNSIGNED_BYTE,v,53);
        [ok,short,g.getError()===g.INVALID_VALUE,all.join()===ref.join()].join()
    "#
        ),
        "0,true,true,true"
    );
    assert_eq!(
        e.console_eval(
            r#"
        g.pixelStorei(g.PACK_ROW_LENGTH,0);
        g.pixelStorei(g.PACK_SKIP_PIXELS,0);
        g.pixelStorei(g.PACK_SKIP_ROWS,0);
        all.fill(33);ref.fill(33);
        g.readPixels(-1,-1,3,3,g.RGBA,g.UNSIGNED_BYTE,v,1);
        for(const i of [21,25,33,37])ref.set([255,0,0,255],i);
        const clipped=all.join()===ref.join();
        g.readPixels(-2147483648,0,2,2,g.RGBA,g.UNSIGNED_BYTE,v);
        const outside=all.join()===ref.join();
        const t=g.createTexture();g.bindTexture(g.TEXTURE_3D,t);
        g.texImage3D(g.TEXTURE_3D,0,g.RGBA8,1,1,1,0,g.RGBA,g.UNSIGNED_BYTE,v,17);
        g.bindFramebuffer(g.FRAMEBUFFER,g.createFramebuffer());
        g.framebufferTextureLayer(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0,t,0,0);
        all.fill(33);
        g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,v,1);
        [clipped,outside,all.slice(4,10).join(),g.getError()].join()
    "#
        ),
        "true,true,33,255,0,0,255,33,0"
    );
}

#[test]
fn webgl2_source_overloads_validate_views_before_later_arguments() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=1 height=1></canvas>",
        "browser_webgl2_source_overloads.html",
    );
    assert_eq!(
        e.console_eval(
            r#"
        const g=document.querySelector('canvas').getContext('webgl2'),a=g.ARRAY_BUFFER;
        const order=[],later={valueOf(){order.push('offset');return 0;}};
        const raw=new ArrayBuffer(8);
        const invalid=[
            ()=>g.bufferData(a,raw,g.STATIC_DRAW,later),
            ()=>g.bufferSubData(a,0,raw,later),
            ()=>g.getBufferSubData(a,0,raw,later),
            ()=>g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,null,later),
            ()=>g.texImage2D(g.TEXTURE_2D,0,g.RGBA8,1,1,0,g.RGBA,g.UNSIGNED_BYTE,{},later),
            ()=>g.compressedTexImage2D(g.TEXTURE_2D,0,0,4,4,0,raw,later,8)
        ];
        const rejected=invalid.every(fn=>{
            try{fn();}catch(e){return e instanceof TypeError&&g.getError()===0;}
            return false;
        });
        g.bindBuffer(a,g.createBuffer());
        g.bufferData(a,{valueOf(){order.push('size');g.getParameter(g.VERSION);return 8;}},
            {valueOf(){order.push('usage');return g.STATIC_DRAW;}});
        [rejected,order.join(),g.getBufferParameter(a,g.BUFFER_SIZE),g.getError()].join('|')
    "#
        ),
        "true|size,usage|8|0"
    );
}

#[test]
fn webgl2_readback_distinguishes_null_from_pack_buffer_offset_zero() {
    let (mut e, _) = canvas_render_px("<canvas></canvas>", "webgl2-null-read.html");
    assert_eq!(
        e.console_eval(
            r#"
        const g=document.querySelector("canvas").getContext("webgl2");
        function read(dst) {
            g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,dst);
            return g.getError();
        }
        const result=[read(null)===g.INVALID_VALUE,read(new Uint8Array(3))===g.INVALID_OPERATION];
        g.bindBuffer(g.PIXEL_PACK_BUFFER,g.createBuffer());
        g.bufferData(g.PIXEL_PACK_BUFFER,4,g.STREAM_READ);
        result.push(read(0)===g.NO_ERROR,read(null)===g.INVALID_OPERATION);
        result.join()
    "#
        ),
        "true,true,true,true"
    );
}

#[test]
fn webgl2_pack_unpack_and_handle_ownership() {
    let (mut e, _) = canvas_render_px("<canvas></canvas>", "browser_webgl2_pack.html");
    assert_eq!(
        e.console_eval(
            r#"
        var g=document.querySelector('canvas').getContext('webgl2');
        var tex=g.createTexture(),f=g.createFramebuffer(),pack=g.createBuffer();
        g.bindTexture(g.TEXTURE_2D,tex);
        g.bindBuffer(g.PIXEL_UNPACK_BUFFER,g.createBuffer());
        g.bufferData(g.PIXEL_UNPACK_BUFFER,new Uint8Array([0,7,8,9,255]),g.STATIC_DRAW);
        g.texImage2D(g.TEXTURE_2D,0,g.RGBA8,1,1,0,g.RGBA,g.UNSIGNED_BYTE,1);
        g.bindFramebuffer(g.FRAMEBUFFER,f);
        g.framebufferTexture2D(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0,g.TEXTURE_2D,tex,0);
        g.bindBuffer(g.PIXEL_PACK_BUFFER,pack);
        g.bufferData(g.PIXEL_PACK_BUFFER,7,g.DYNAMIC_DRAW);
        g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,2);
        var bytes=new Uint8Array(7);
        g.getBufferSubData(g.PIXEL_PACK_BUFFER,0,bytes);
        [bytes.join(),g.getError()].join()
    "#
        ),
        "0,0,7,8,9,255,0,0"
    );
    assert_eq!(
        e.console_eval(
            r#"
        g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,4);
        var overflow=g.getError()===g.INVALID_OPERATION;
        var other=document.createElement('canvas').getContext('webgl2');
        other.bindTexture(other.TEXTURE_2D,tex);
        var textureError=other.getError()===other.INVALID_OPERATION;
        other.bindVertexArray(g.createVertexArray());
        [overflow,textureError,other.getError()===other.INVALID_OPERATION].join()
    "#
        ),
        "true,true,true"
    );
}

#[test]
fn webgl2_volume_layer_cube_and_integer_lookups() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=1 height=1></canvas>",
        "browser_webgl2_lookups.html",
    );
    assert_eq!(e.console_eval(r#"
        var g=document.querySelector('canvas').getContext('webgl2');
        function program(fragment) {
          const p=g.createProgram();
          function add(stage,src){
            const s=g.createShader(stage);
            g.shaderSource(s,'#version 300 es\n'+src);
            g.compileShader(s);
            if(!g.getShaderParameter(s,g.COMPILE_STATUS))throw Error(g.getShaderInfoLog(s));
            g.attachShader(p,s);
          }
          add(g.VERTEX_SHADER,'void main(){gl_Position=vec4(0.,0.,0.,1.);}');
          add(g.FRAGMENT_SHADER,'precision highp float;'+fragment);
          g.linkProgram(p);g.useProgram(p);return p;
        }
        function bind(unit,target){
          g.activeTexture(g.TEXTURE0+unit);
          g.bindTexture(target,g.createTexture());
        }
        var p=program('uniform highp sampler3D volume; uniform highp sampler2DArray layers; uniform samplerCube cube; out vec4 result; void main(){result=vec4(texture(volume,vec3(0.5)).r,texelFetch(layers,ivec3(0,0,1),0).g,textureLod(cube,vec3(0.,0.,-1.),0.).b,float(textureSize(volume,0).z)*0.5);}');
        var v=g.TEXTURE_3D,a=g.TEXTURE_2D_ARRAY;
        for(const target of [v,a]){
          bind(target===v?0:1,target);
          g.texStorage3D(target,1,g.RGBA8,1,1,2);
          g.texSubImage3D(target,0,0,0,0,1,1,2,g.RGBA,g.UNSIGNED_BYTE,new Uint8Array([20,10,0,255,100,70,0,255]));
        }
        bind(2,g.TEXTURE_CUBE_MAP);
        g.texStorage2D(g.TEXTURE_CUBE_MAP,1,g.RGBA8,1,1);
        g.texSubImage2D(g.TEXTURE_CUBE_MAP_NEGATIVE_Z,0,0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,new Uint8Array([0,0,173,255]));
        g.drawArrays(g.POINTS,0,1);
        var conflict=g.getError()===g.INVALID_OPERATION;
        g.uniform1i(g.getUniformLocation(p,'layers'),1);
        g.uniform1i(g.getUniformLocation(p,'cube'),2);
        g.drawArrays(g.POINTS,0,1);
        var out=new Uint8Array(4);g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,out);
        [conflict,out.join(),g.getError()].join()
    "#),"true,60,70,173,255,0");
    assert_eq!(e.console_eval(r#"
        var ip=program('uniform highp usampler2D tex;out highp uvec4 result;void main(){result=texelFetch(tex,ivec2(0),0);}');
        bind(0,g.TEXTURE_2D);
        g.texImage2D(g.TEXTURE_2D,0,g.RGBA32UI,1,1,0,g.RGBA_INTEGER,g.UNSIGNED_INT,new Uint32Array([4294967295,16777217,42,7]));
        g.texParameteri(g.TEXTURE_2D,g.TEXTURE_MIN_FILTER,g.NEAREST);
        g.texParameteri(g.TEXTURE_2D,g.TEXTURE_MAG_FILTER,g.NEAREST);
        g.bindFramebuffer(g.FRAMEBUFFER,g.createFramebuffer());
        g.bindRenderbuffer(g.RENDERBUFFER,g.createRenderbuffer());
        g.renderbufferStorage(g.RENDERBUFFER,g.RGBA32UI,1,1);
        g.framebufferRenderbuffer(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0,g.RENDERBUFFER,g.getParameter(g.RENDERBUFFER_BINDING));
        g.drawArrays(g.POINTS,0,1);
        var words=new Uint32Array(4);
        g.readPixels(0,0,1,1,g.RGBA_INTEGER,g.UNSIGNED_INT,words);
        [words.join(),g.getError()].join()
    "#),"4294967295,16777217,42,7,0");
}

#[test]
fn webgl2_default_framebuffer_honors_attributes_after_resize() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=2 height=2></canvas>",
        "browser_webgl2_default_attributes.html",
    );
    assert_eq!(e.console_eval(r#"
        var c=document.querySelector('canvas');
        var g=c.getContext('webgl2',{alpha:false,depth:false,stencil:true,antialias:true});
        var attrs=g.getContextAttributes();
        var pixel=new Uint8Array(4);
        function read() {
          g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,pixel);
          return pixel.join();
        }
        g.clearColor(1,0,0,0);g.clear(g.COLOR_BUFFER_BIT);
        c.width=c.width;c.height=c.height;
        var before=read();c.width=3;
        [attrs.alpha,attrs.depth,attrs.stencil,attrs.antialias,
         g.getParameter(g.ALPHA_BITS),g.getParameter(g.DEPTH_BITS),g.getParameter(g.STENCIL_BITS),
         g.getParameter(g.SAMPLES),g.getParameter(g.SAMPLE_BUFFERS),before,read(),g.getError()].join()
    "#),"false,false,true,true,0,0,8,4,1,255,0,0,255,0,0,0,255,0");
    assert_eq!(
        e.console_eval(
            r#"
        var p=g.createProgram();
        function add(type,body) {
          const shader=g.createShader(type);
          g.shaderSource(shader,'#version 300 es\n'+body);
          g.compileShader(shader);g.attachShader(p,shader);
        }
        add(g.VERTEX_SHADER,'void main(){gl_Position=vec4(-0.6666667,-0.5,0.,1.);}');
        add(g.FRAGMENT_SHADER,'precision highp float;out vec4 c;void main(){c=vec4(1.,0.,0.,0.);}');
        g.linkProgram(p);g.useProgram(p);g.viewport(0,0,3,2);
        g.clearStencil(2);g.clear(g.STENCIL_BUFFER_BIT);
        g.enable(g.STENCIL_TEST);g.stencilFunc(g.EQUAL,1,255);
        g.drawArrays(g.POINTS,0,1);
        var rejected=read();
        g.stencilFunc(g.EQUAL,2,255);
        g.enable(g.SAMPLE_COVERAGE);g.sampleCoverage(0.5,false);
        g.drawArrays(g.POINTS,0,1);
        [rejected,read(),g.getError()].join()
    "#
        ),
        "0,0,0,255,128,0,0,255,0"
    );
    assert_eq!(
        e.console_eval(
            r#"
        g.disable(g.SAMPLE_COVERAGE);
        g.enable(g.SAMPLE_ALPHA_TO_COVERAGE);
        g.clearColor(0,0,0,1);g.clear(g.COLOR_BUFFER_BIT);
        g.drawArrays(g.POINTS,0,1);
        [g.getParameter(g.SAMPLE_ALPHA_TO_COVERAGE),read(),g.getError(),
         c.toDataURL().startsWith('data:image/png;base64,iVBOR')].join()
    "#
        ),
        "true,0,0,0,255,0,true"
    );
}

#[test]
fn webgl2_vao_collection_preserves_instanced_inputs_and_element_buffer() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=2 height=1></canvas>",
        "browser_webgl2_vao_collection.html",
    );
    assert_eq!(e.console_eval(r#"
        var g=document.querySelector('canvas').getContext('webgl2',{antialias:false});
        var a=g.ARRAY_BUFFER,e=g.ELEMENT_ARRAY_BUFFER,p=g.createProgram();
        function add(type,body){
            var s=g.createShader(type);
            g.shaderSource(s,'#version 300 es\nprecision highp float;'+body);
            g.compileShader(s);
            g.attachShader(p,s);
        }
        add(g.VERTEX_SHADER,'layout(location=3) in float x;flat out int k;void main(){k=gl_InstanceID;gl_Position=vec4(x,0.,0.,1.);gl_PointSize=1.;}');
        add(g.FRAGMENT_SHADER,'flat in int k;out vec4 c;void main(){c=k==0?vec4(1,0,0,1):vec4(0,1,0,1);}');
        g.linkProgram(p);
        g.useProgram(p);
        function saved(){
            var v=g.createVertexArray(),b=g.createBuffer(),el=g.createBuffer();
            g.bindVertexArray(v);
            g.bindBuffer(a,b);
            g.bufferData(a,new Float32Array([0,-.5,.5]),g.STATIC_DRAW);
            g.vertexAttribPointer(3,1,g.FLOAT,false,4,4);
            g.enableVertexAttribArray(3);
            g.vertexAttribDivisor(3,1);
            g.bindBuffer(e,el);
            g.bufferData(e,new Uint8Array([255,0]),g.STATIC_DRAW);
            g.bindVertexArray(null);
            g.deleteBuffer(b);
            g.deleteBuffer(el);
            return v;
        }
        var v=saved(),dead=g.createVertexArray();
        g.deleteVertexArray(dead);
        function temporary(){
            var tmp=g.createVertexArray();
            if(!tmp)return false;
            g.bindVertexArray(tmp);
            if(g.getParameter(g.ELEMENT_ARRAY_BUFFER_BINDING)!==null)return false;
            g.bindBuffer(e,g.createBuffer());
            g.bufferData(e,32,g.STATIC_DRAW);
            return g.getError()===0;
        }
        var count=0;
        while(count<1300&&temporary())count++;
        g.bindVertexArray(v);
        g.deleteVertexArray(dead);
        var repeat=g.getError();
        g.bindVertexArray(dead);
        var rejected=g.getError()===g.INVALID_OPERATION&&g.getParameter(g.VERTEX_ARRAY_BINDING)===v;
        function draw(n){
            g.drawElementsInstanced(g.POINTS,1,g.UNSIGNED_BYTE,1,n);
            var error=g.getError(),pixel=new Uint8Array(8);
            g.readPixels(0,0,2,1,g.RGBA,g.UNSIGNED_BYTE,pixel);
            return [error,pixel.join()];
        }
        [count,repeat,rejected,g.getVertexAttrib(3,g.VERTEX_ATTRIB_ARRAY_DIVISOR),
         draw(3),draw(2),g.getError()].join()
    "#),"1300,0,true,1,1282,0,0,0,0,0,0,0,0,0,255,0,0,255,0,255,0,255,0");
}

#[test]
fn webgl2_buffer_resize_reclaims_unreferenced_vao_storage() {
    let (mut e, _) = canvas_render_px("<canvas></canvas>", "browser_webgl2_vao_resize.html");
    assert_eq!(
        e.console_eval(
            r#"
        var g=document.querySelector('canvas').getContext('webgl2');
        var a=g.ARRAY_BUFFER,e=g.ELEMENT_ARRAY_BUFFER,dst=g.createBuffer();
        function setup(){
            var v=g.createVertexArray(),b=g.createBuffer();
            g.bindVertexArray(v);
            g.bindBuffer(e,b);
            g.bufferData(e,10<<20,g.STATIC_DRAW);
            g.bindVertexArray(null);
            g.deleteBuffer(b);
            return v;
        }
        var retained=setup();
        g.bindBuffer(a,dst);
        g.bufferData(a,10<<20,g.STATIC_DRAW);
        var failed=g.getError()===g.OUT_OF_MEMORY&&g.getBufferParameter(a,g.BUFFER_SIZE)===0;
        g.bindVertexArray(retained);
        var intact=g.getBufferParameter(e,g.BUFFER_SIZE)===(10<<20);
        g.deleteVertexArray(retained);
        g.bufferData(a,10<<20,g.STATIC_DRAW);
        [failed,intact,g.getBufferParameter(a,g.BUFFER_SIZE),g.getError()].join()
    "#
        ),
        "true,true,10485760,0"
    );
}

#[test]
fn webgl2_numeric_query_errors_return_typed_defaults() {
    let (mut e, _) = canvas_render_px("<canvas></canvas>", "browser_webgl2_query_errors.html");
    assert_eq!(
        e.console_eval(
            r#"
        var g=document.querySelector('canvas').getContext('webgl2');
        var f=document.createElement('canvas').getContext('webgl2').createProgram();
        var p=g.createProgram(),max=g.getParameter(g.MAX_VERTEX_ATTRIBS);
        g.bindBuffer(g.ARRAY_BUFFER,g.createBuffer());
        g.vertexAttribPointer(1,2,g.FLOAT,false,12,4);
        [g.getVertexAttribOffset(1,0),g.getError()===g.INVALID_ENUM,
         g.getVertexAttribOffset(max,g.VERTEX_ATTRIB_ARRAY_POINTER),g.getError()===g.INVALID_VALUE,
         g.getVertexAttribOffset(1,g.VERTEX_ATTRIB_ARRAY_POINTER),g.getError(),
         g.checkFramebufferStatus(-1),g.getError()===g.INVALID_ENUM,
         g.getFragDataLocation(f,'c'),g.getError()===g.INVALID_OPERATION,
         g.getFragDataLocation(p,'c'),g.getError()===g.INVALID_OPERATION].join()
    "#
        ),
        "0,true,0,true,4,0,0,true,-1,true,-1,true"
    );
}

#[test]
fn webgl2_renderbuffer_and_sampler_collection_preserves_native_bindings() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=2 height=2></canvas>",
        "browser_webgl2_renderbuffer_collection.html",
    );
    assert_eq!(
        e.console_eval(
            r#"
        var g=document.querySelector('canvas').getContext('webgl2');
        var r=g.RENDERBUFFER,f=g.FRAMEBUFFER,a=g.COLOR_ATTACHMENT0;
        function setup(){
            var rb=g.createRenderbuffer(),frame=g.createFramebuffer(),s=g.createSampler();
            rb.tag=17;
            g.bindRenderbuffer(r,rb);
            g.renderbufferStorage(r,g.RGBA8,2,2);
            g.bindFramebuffer(f,frame);
            g.framebufferRenderbuffer(f,a,r,rb);
            g.clearColor(1,0,0,1);
            g.clear(g.COLOR_BUFFER_BIT);
            g.bindFramebuffer(f,null);
            g.deleteRenderbuffer(rb);
            s.tag=23;
            g.samplerParameteri(s,g.TEXTURE_MIN_FILTER,g.NEAREST);
            g.bindSampler(4,s);
            return frame;
        }
        var saved=setup();
        function temporary(){
            var rb=g.createRenderbuffer(),s=g.createSampler();
            if(!rb||!s||g.isRenderbuffer(rb)||!g.isSampler(s))return false;
            g.bindRenderbuffer(r,rb);
            if(g.getRenderbufferParameter(r,g.RENDERBUFFER_WIDTH)!==0)return false;
            g.renderbufferStorage(r,g.RGBA8,1,1);
            if(g.getSamplerParameter(s,g.TEXTURE_MIN_FILTER)!==g.NEAREST_MIPMAP_LINEAR)return false;
            g.samplerParameteri(s,g.TEXTURE_MIN_FILTER,g.LINEAR);
            g.bindSampler(1,s);
            return true;
        }
        var n=0;
        while(n<1100&&temporary())n++;
        g.bindFramebuffer(f,saved);
        var attached=g.getFramebufferAttachmentParameter(f,a,g.FRAMEBUFFER_ATTACHMENT_OBJECT_NAME);
        var pixel=new Uint8Array(4);
        g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,pixel);
        g.activeTexture(g.TEXTURE4);
        var s=g.getParameter(g.SAMPLER_BINDING);
        [n,attached.tag,g.isRenderbuffer(attached),pixel.join(),s.tag,
         g.getSamplerParameter(s,g.TEXTURE_MIN_FILTER)===g.NEAREST,g.getError()].join()
    "#
        ),
        "1100,17,false,255,0,0,255,23,true,0"
    );
}

#[test]
fn webgl2_mipmap_generation_replaces_all_old_levels_within_budget() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=1 height=1></canvas>",
        "browser_webgl2_mip_replace.html",
    );
    assert_eq!(
        e.console_eval(
            r#"
        var g=document.querySelector('canvas').getContext('webgl2');
        var t=g.TEXTURE_2D,f=g.FRAMEBUFFER,a=g.COLOR_ATTACHMENT0,tex=g.createTexture();
        // 92 MiB of array storage plus exactly 4 MiB split across levels 0 and 2.
        g.bindTexture(g.TEXTURE_2D_ARRAY,g.createTexture());
        g.texStorage3D(g.TEXTURE_2D_ARRAY,1,g.RGBA8,1024,1024,23);
        g.bindTexture(t,tex);
        g.texImage2D(t,0,g.RGBA8,32,32,0,g.RGBA,g.UNSIGNED_BYTE,null);
        g.texImage2D(t,2,g.RGBA8,1024,1023,0,g.RGBA,g.UNSIGNED_BYTE,null);
        g.bindFramebuffer(f,g.createFramebuffer());
        g.framebufferTexture2D(f,a,t,tex,0);
        g.clearColor(1,0,0,1);
        g.clear(g.COLOR_BUFFER_BIT);
        g.framebufferTexture2D(f,a,t,tex,2);
        var before=g.checkFramebufferStatus(f)===g.FRAMEBUFFER_INCOMPLETE_ATTACHMENT;
        g.generateMipmap(t);
        var after=g.checkFramebufferStatus(f)===g.FRAMEBUFFER_COMPLETE;
        var pixel=new Uint8Array(4);
        g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,pixel);
        [before,after,pixel.join(),g.getError()].join()
    "#
        ),
        "true,true,255,0,0,255,0"
    );
}

#[test]
fn webgl2_texture_collection_preserves_bindings_and_attachments() {
    let (mut e, _) = canvas_render_px(
        "<canvas></canvas>",
        "browser_webgl2_texture_collection.html",
    );
    assert_eq!(e.console_eval(r#"
        var g=document.querySelector('canvas').getContext('webgl2'), t=g.TEXTURE_2D;
        var retained=g.createTexture(), frame=g.createFramebuffer();
        g.bindFramebuffer(g.FRAMEBUFFER,frame);
        function prepare() {
            let attached=g.createTexture(),bound=g.createTexture();
            g.bindTexture(t,attached);
            attached.marker=1;
            g.texStorage2D(t,1,g.RGBA8,1,1);
            g.framebufferTexture2D(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0,t,attached,0);
            g.activeTexture(g.TEXTURE1);
            bound.marker=2;
            g.bindTexture(t,bound);
            g.activeTexture(g.TEXTURE0);
            g.bindTexture(t,retained);
            g.bindTexture(t,null);
        }
        prepare();
        function replace(){
            g.bindTexture(t,g.createTexture());
            g.texStorage2D(t,1,g.RGBA8,512,512);
        }
        g.bindFramebuffer(g.FRAMEBUFFER,null);
        for(let i=0;i<40;i++) replace();
        for(let i=0;i<1100;i++) g.bindFramebuffer(g.FRAMEBUFFER,g.createFramebuffer());
        g.bindFramebuffer(g.FRAMEBUFFER,frame);
        let saved=g.getFramebufferAttachmentParameter(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0,g.FRAMEBUFFER_ATTACHMENT_OBJECT_NAME);
        g.activeTexture(g.TEXTURE1);
        let other=g.getParameter(g.TEXTURE_BINDING_2D);
        g.bindTexture(t,retained);
        [saved.marker,other.marker,g.isTexture(retained),g.getParameter(g.TEXTURE_BINDING_2D)===retained,
            g.checkFramebufferStatus(g.FRAMEBUFFER)===g.FRAMEBUFFER_COMPLETE,g.getError()].join()
    "#),"1,2,true,true,true,0");
}

#[test]
fn webgl2_byte_integer_layers_preserve_sign_and_default_channels() {
    let (mut e, _) = canvas_render_px("<canvas></canvas>", "webgl2_integer_layers.html");
    assert_eq!(
        e.console_eval(
            r#"
        const g=document.querySelector("canvas").getContext("webgl2");
        const texture=g.createTexture(), target=g.TEXTURE_2D_ARRAY;
        g.bindTexture(target,texture);
        g.texStorage3D(target,1,g.R8I,512,512,8);
        g.texSubImage3D(target,0,0,0,7,1,1,1,g.RED_INTEGER,g.BYTE,new Int8Array([-128]));
        g.bindFramebuffer(g.FRAMEBUFFER,g.createFramebuffer());
        function read(layer){
          g.framebufferTextureLayer(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0,texture,0,layer);
          const data=new Int32Array(4);
          g.readPixels(0,0,1,1,g.RGBA_INTEGER,g.INT,data);
          return data.join();
        }
        [read(7),read(0),g.getError()].join()
    "#
        ),
        "-128,0,0,1,0,0,0,1,0"
    );
}

#[test]
fn webgl2_paint_retains_display_pixels_after_discarding_back_buffer() {
    let (mut e, at) = canvas_render_px(
        r#"<body style="margin:0"><canvas width=2 height=2></canvas>
    <script>
    var g=document.querySelector("canvas").getContext("webgl2");
    g.clearColor(1,0,0,1);g.clear(g.COLOR_BUFFER_BIT);
    </script>"#,
        "browser_webgl2_paint.html",
    );
    assert_eq!(
        e.console_eval(
            "var p=new Uint8Array(4);g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,p);p.join()"
        ),
        "0,0,0,0"
    );
    assert_eq!(at(e.render(), 0, 0), [255, 0, 0, 255]);
    e.console_eval("g.clearColor(0,1,0,1);g.clear(g.COLOR_BUFFER_BIT)");
    assert_eq!(at(e.render(), 0, 0), [0, 255, 0, 255]);
}

#[test]
fn webgl2_presentation_preserves_only_requested_or_detached_buffers() {
    let (mut e, _) = canvas_render_px(
        r#"<canvas id=a width=1 height=1></canvas><canvas id=b width=1 height=1></canvas><script>
        var result=[];
        var contexts=[document.getElementById("a"),document.getElementById("b"),document.createElement("canvas")].map((c,i)=>{
            const gl=c.getContext("webgl2",{preserveDrawingBuffer:i===1});
            gl.clearColor(1,0,0,1);gl.clear(gl.COLOR_BUFFER_BIT);
            return gl;
        });
        requestAnimationFrame(()=>requestAnimationFrame(()=>{
            for(const gl of contexts){
                const p=new Uint8Array(4);
                gl.readPixels(0,0,1,1,gl.RGBA,gl.UNSIGNED_BYTE,p);
                result.push(p[0],gl.getContextAttributes().preserveDrawingBuffer);
            }
        }));
    </script>"#,
        "browser_webgl2_present.html",
    );
    for _ in 0..10 {
        if e.console_eval("result.length") == "6" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(18));
        e.tick();
    }
    assert_eq!(
        e.console_eval("result.join()"),
        "0,false,255,true,255,false"
    );
}

#[test]
fn webgl2_unreachable_detached_contexts_release_capacity() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=1 height=1></canvas>",
        "browser_webgl2_collect_contexts.html",
    );
    assert_eq!(
        e.console_eval(
            r#"
        function tinyCanvas() {
            const c=document.createElement("canvas");
            c.width=1;c.height=1;
            return c;
        }
        function paintRed(c) {
            const g=c.getContext("webgl2",{preserveDrawingBuffer:true});
            g.clearColor(1,0,0,1);
            g.clear(g.COLOR_BUFFER_BIT);
        }
        const retained=tinyCanvas();
        paintRed(retained);
        paintRed(document.querySelector("canvas"));
        function allocateUnused() {
            for(let i=0;i<62;i++) {
                if(!tinyCanvas().getContext("webgl2")) return false;
            }
            return true;
        }
        allocateUnused()
    "#
        ),
        "true"
    );
    assert_eq!(
        e.console_eval(
            r#"
        function redChannel(c) {
            const g=c.getContext("webgl2");
            const p=new Uint8Array(4);
            g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,p);
            return p[0];
        }
        [allocateUnused(),redChannel(retained),redChannel(document.querySelector("canvas"))].join()
    "#
        ),
        "true,255,255"
    );
}

#[test]
fn webgl2_software_context_attributes_and_retry() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=1 height=1></canvas>",
        "browser_webgl2_software_context.html",
    );
    assert_eq!(e.console_eval(r#"
        var c=document.querySelector('canvas'),errors=[],invalid=false;
        c.addEventListener('webglcontextcreationerror',event=>errors.push(event.statusMessage));
        try{c.getContext('webgl2',{powerPreference:'turbo'})}catch(e){invalid=e instanceof TypeError}
        var noGpu=c.getContext('webgl2',{failIfMajorPerformanceCaveat:true});
        var keys=[];
        var options=new Proxy({powerPreference:'low-power',desynchronized:true},
            {get:(obj,key)=>{keys.push(key);return obj[key]}});
        var gl=c.getContext('webgl2',options),attrs=gl.getContextAttributes();
        [invalid,noGpu===null,errors.length,errors[0].includes('software'),keys.join(),
         attrs.desynchronized,attrs.failIfMajorPerformanceCaveat,attrs.powerPreference,
         gl===c.getContext('webgl2',{failIfMajorPerformanceCaveat:true})].join()
    "#),"true,true,1,true,alpha,antialias,depth,desynchronized,failIfMajorPerformanceCaveat,powerPreference,premultipliedAlpha,preserveDrawingBuffer,stencil,false,false,default,true");
}

#[test]
fn webgl2_creation_error_is_trusted_and_distinct_from_mode_conflicts() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=1 height=1></canvas>",
        "browser_webgl2_creation_error.html",
    );
    assert_eq!(
        e.console_eval(
            r#"
        var owner=document.querySelector('canvas'), observed=[];
        function report(event) {
            observed.push(event instanceof WebGLContextEvent,event instanceof Event,
                event.isTrusted,event.cancelable,!event.bubbles,event.target===owner,
                event.statusMessage.length>0);
            event.preventDefault();observed.push(event.defaultPrevented);
        }
        var synthetic=new WebGLContextEvent("custom",{statusMessage:123});
        observed.push(synthetic.statusMessage==="123",!synthetic.isTrusted,
            new WebGLContextEvent("custom").statusMessage==="");
        var used=document.createElement("canvas");
        used.addEventListener("webglcontextcreationerror",report);
        used.getContext("2d");observed.push(used.getContext("webgl2")===null);
        var retained=[];
        for(let i=0;i<64;i++){
            const canvas=document.createElement("canvas");canvas.width=1;canvas.height=1;
            retained.push(canvas.getContext("webgl2"));
        }
        owner.addEventListener("webglcontextcreationerror",report);
        observed.push(owner.getContext("webgl2")===null,retained.every(Boolean));
        [observed.length,observed.every(Boolean)].join()
    "#
        ),
        "14,true"
    );
}

#[test]
fn webgl2_small_contexts_share_a_drawing_buffer_budget() {
    let (mut e, _) = canvas_render_px("<canvas></canvas>", "browser_webgl2_small_contexts.html");
    assert_eq!(
        e.console_eval(
            r#"
        var small=[];
        for(let i=0;i<50;++i){
            const c=document.createElement("canvas");
            c.width=1;c.height=1;
            const g=c.getContext("webgl2");
            g.clearColor(1,0,0,1);g.clear(g.COLOR_BUFFER_BIT);
            small.push(g);
        }
        var pixels=new Uint8Array(4);
        small[0].readPixels(0,0,1,1,small[0].RGBA,small[0].UNSIGNED_BYTE,pixels);
        [small.length,pixels.join(),small[49].getError()].join()
    "#
        ),
        "50,255,0,0,255,0"
    );
}

#[test]
fn webgl2_resource_arguments_check_native_interfaces_before_gl_ownership() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=1 height=1></canvas>",
        "browser_webgl2_resources.html",
    );
    assert_eq!(e.console_eval(r#"
        const g=document.querySelector('canvas').getContext('webgl2');
        const other=document.createElement('canvas').getContext('webgl2');
        const b=g.createBuffer(),t=g.createTexture(),p=g.createProgram();
        const rejected=fn=>{
            try{fn();}catch(e){return e instanceof TypeError && g.getError()===g.NO_ERROR;}
            return false;
        };
        let order=[];
        const cases=[
            ()=>g.bindBuffer(g.ARRAY_BUFFER,Object.create(WebGLBuffer.prototype)),
            ()=>g.isBuffer(new Proxy(b,{})),
            ()=>g.deleteTexture(b),
            ()=>g.attachShader(p,t),
            ()=>g.getUniform(p,Object.create(WebGLUniformLocation.prototype)),
            ()=>g.uniform1fv(b,{[Symbol.iterator](){order.push('iterator');return [][Symbol.iterator]();}}),
            ()=>g.bindBufferRange({valueOf(){order.push('target');return g.UNIFORM_BUFFER;}},0,t,
                {valueOf(){order.push('offset');return 0;}},16),
            ()=>g.getAttachedShaders(null),
            ()=>g.getShaderSource(p),
            ()=>g.bindVertexArray({}),
            ()=>g.getUniformBlockIndex(b,{toString(){order.push('name');return 'Paint';}}),
        ];
        const ok=cases.every(rejected);
        Object.setPrototypeOf(b,null);
        g.bindBuffer(g.ARRAY_BUFFER,b);
        const genuine=g.getParameter(g.ARRAY_BUFFER_BINDING)===b && g.getError()===0;
        g.bindBuffer(g.ARRAY_BUFFER,other.createBuffer());
        const foreign=g.getError()===g.INVALID_OPERATION && g.getParameter(g.ARRAY_BUFFER_BINDING)===b;
        g.deleteBuffer(b);g.bindBuffer(g.ARRAY_BUFFER,b);
        const deleted=g.getError()===g.INVALID_OPERATION;
        g.bindBuffer(g.ARRAY_BUFFER,undefined);
        g.deleteBuffer(undefined);
        [ok,order.join(),genuine,foreign,deleted,g.isBuffer(null),g.getError()].join('|')
    "#), "true|target|true|true|true|false|0");
}

#[test]
fn webgl2_resource_labels_follow_wrappers_and_validate_receivers() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=1 height=1></canvas>",
        "browser_webgl2_object_labels.html",
    );
    assert_eq!(e.console_eval(r#"
        var gl=document.querySelector('canvas').getContext('webgl2');
        var objects=[gl.createBuffer(),gl.createFramebuffer(),gl.createProgram(),
            gl.createQuery(),gl.createRenderbuffer(),gl.createSampler(),gl.createShader(gl.VERTEX_SHADER),
            gl.fenceSync(gl.SYNC_GPU_COMMANDS_COMPLETE,0),gl.createTexture(),
            gl.createTransformFeedback(),gl.createVertexArray()];
        var result=[objects.every(o=>o instanceof WebGLObject && o.label===''),
            !(gl instanceof WebGLObject),!(gl.getShaderPrecisionFormat(gl.VERTEX_SHADER,gl.HIGH_FLOAT) instanceof WebGLObject)];
        var b=objects[0];Object.freeze(b);b.label='position\ud800';
        gl.deleteBuffer(b);
        result.push(b.label==='position\ufffd',gl.createBuffer().label==='');
        let descriptor=Object.getOwnPropertyDescriptor(WebGLObject.prototype,'label');
        for(let call of [()=>new WebGLObject(),()=>descriptor.get.call(Object.create(WebGLBuffer.prototype)),
          ()=>descriptor.set.call(gl,'x')]){
            try{call();result.push(false)}catch(e){result.push(e instanceof TypeError)}
        }
        result.push(gl.getError());result.join()
    "#),"true,true,true,true,true,true,true,true,0");
}

#[test]
fn webgl2_drawing_buffer_storage_and_canvas_reset() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=4 height=5></canvas>",
        "browser_webgl2_drawing_storage.html",
    );
    assert_eq!(e.console_eval(r#"
        var c=document.querySelector('canvas'), g=c.getContext('webgl2',{antialias:true});
        var raw=new Uint8Array(4);
        function pixel() {
            g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,raw);
            return raw.join();
        }
        var result=[g.drawingBufferFormat===g.RGBA8];
        g.clearColor(.5,0,0,1);g.clear(g.COLOR_BUFFER_BIT);
        g.drawingBufferStorage(g.SRGB8_ALPHA8,3,2);
        result.push(pixel(),g.getParameter(g.VIEWPORT).join(),c.width,c.height,
            g.getFramebufferAttachmentParameter(g.FRAMEBUFFER,g.BACK,g.FRAMEBUFFER_ATTACHMENT_COLOR_ENCODING)===g.SRGB);
        g.clear(g.COLOR_BUFFER_BIT);
        g.drawingBufferStorage(g.RGBA8,-1,2);result.push(g.getError()===g.INVALID_VALUE);
        g.drawingBufferStorage(g.RGBA16F,1,1);result.push(g.getError()===g.INVALID_ENUM);
        result.push(g.drawingBufferWidth,g.drawingBufferHeight,pixel());
        c.width=c.width;
        result.push(g.drawingBufferWidth,g.drawingBufferHeight,pixel(),g.getError());
        result.join()
    "#),"true,0,0,0,0,0,0,4,5,4,5,true,true,true,3,2,188,0,0,255,4,5,0,0,0,0,0");
    assert_eq!(e.console_eval(r#"
        var off=new OffscreenCanvas(4,5),gl=off.getContext('webgl2',{antialias:false});
        gl.drawingBufferStorage(gl.RGBA8,2,3);
        gl.clearColor(1,0,0,1);gl.clear(gl.COLOR_BUFFER_BIT);
        var bitmap=off.transferToImageBitmap();
        gl.readPixels(0,0,1,1,gl.RGBA,gl.UNSIGNED_BYTE,raw);
        [bitmap.width,bitmap.height,gl.drawingBufferWidth,gl.drawingBufferHeight,raw.join(),gl.getError()].join()
    "#),"4,5,2,3,0,0,0,0,0");
}

#[test]
fn webgl2_canvas_sizing_and_premultiplied_compositing() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=0 height=0></canvas>",
        "browser_webgl2_size_alpha.html",
    );
    assert_eq!(e.console_eval(r#"
        var c=document.querySelector("canvas"),g=c.getContext("webgl2"),d=document.createElement("canvas");
        var sizes=[g.drawingBufferWidth,g.drawingBufferHeight];
        c.width=5000;c.height=8;sizes.push(g.drawingBufferWidth,g.drawingBufferHeight);
        c.width=1;c.height=1;
        g.clearColor(64/255,0,0,128/255);g.clear(g.COLOR_BUFFER_BIT);
        var ctx=d.getContext("2d");ctx.drawImage(c,0,0);
        var raw=new Uint8Array(4);
        g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,raw);
        [sizes.join(),raw.join(),ctx.getImageData(0,0,1,1).data.join(),g.getError()].join()
    "#),"1,1,4096,8,64,0,0,128,128,0,0,128,0");
}

#[test]
fn webgl2_volume_upload_accepts_offsets_beyond_one_framebuffer() {
    let (mut e, _) = canvas_render_px("<canvas></canvas>", "browser_webgl2_large_volume.html");
    assert_eq!(
        e.console_eval(
            r#"
        var gl=document.querySelector("canvas").getContext("webgl2");
        var t=gl.createTexture(),offset=16*1024*1024;
        var src=new Uint8Array(offset+4);
        src.set([13,27,42,255],offset);
        gl.bindTexture(gl.TEXTURE_3D,t);
        gl.texImage3D(gl.TEXTURE_3D,0,gl.RGBA8,1,1,1,0,gl.RGBA,gl.UNSIGNED_BYTE,src,offset);
        gl.bindFramebuffer(gl.FRAMEBUFFER,gl.createFramebuffer());
        gl.framebufferTextureLayer(gl.FRAMEBUFFER,gl.COLOR_ATTACHMENT0,t,0,0);
        var pixel=new Uint8Array(4);
        gl.readPixels(0,0,1,1,gl.RGBA,gl.UNSIGNED_BYTE,pixel);
        [pixel.join(),gl.getError()].join()
    "#
        ),
        "13,27,42,255,0"
    );
}

#[test]
fn webgl2_shared_texture_upload_copies_only_the_view() {
    let (mut e, _) = canvas_render_px("<canvas></canvas>", "browser_webgl2_shared_upload.html");
    assert_eq!(e.console_eval(r#"
        var gl=document.querySelector("canvas").getContext("webgl2"),src=new Uint8Array(new SharedArrayBuffer(12),4,4);
        src.set([2,4,6,255]);
        var t=gl.createTexture();
        gl.bindTexture(gl.TEXTURE_2D,t);
        gl.texImage2D(gl.TEXTURE_2D,0,gl.RGBA8,1,1,0,gl.RGBA,gl.UNSIGNED_BYTE,src);
        src.fill(0);
        gl.bindFramebuffer(gl.FRAMEBUFFER,gl.createFramebuffer());
        gl.framebufferTexture2D(gl.FRAMEBUFFER,gl.COLOR_ATTACHMENT0,gl.TEXTURE_2D,t,0);
        var pixel=new Uint8Array(4);
        gl.readPixels(0,0,1,1,gl.RGBA,gl.UNSIGNED_BYTE,pixel);
        [pixel.join(),gl.getError()].join()
    "#), "2,4,6,255,0");
}

#[test]
fn webgl2_dom_uploads_select_layers_and_preserve_clipped_destinations() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=2 height=1></canvas>",
        "browser_webgl2_dom_copy.html",
    );
    assert_eq!(
        e.console_eval(
            r#"
        var canvas=document.querySelector('canvas'), g=canvas.getContext('webgl2');
        var read=new Uint8Array(8),fb=g.createFramebuffer();
        var target=g.TEXTURE_2D_ARRAY,tex=g.createTexture();
        g.bindTexture(target,tex);
        var image=new ImageData(new Uint8ClampedArray([
          1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16]),2,2);
        g.texImage3D(target,0,g.RGBA8,2,1,2,0,g.RGBA,g.UNSIGNED_BYTE,image);
        g.bindFramebuffer(g.FRAMEBUFFER,fb);
        function layer(z){
          g.framebufferTextureLayer(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0,tex,0,z);
          g.readPixels(0,0,2,1,g.RGBA,g.UNSIGNED_BYTE,read);
          return read.join();
        }
        [layer(0),layer(1),g.getError()].join()
    "#
        ),
        "1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,0"
    );
    assert_eq!(
        e.console_eval(
            r#"
        var integerTex=g.createTexture(),rgba=new Uint32Array(4);
        g.bindTexture(g.TEXTURE_2D,integerTex);
        g.pixelStorei(g.UNPACK_PREMULTIPLY_ALPHA_WEBGL,true);
        g.texImage2D(g.TEXTURE_2D,0,g.RGBA8UI,g.RGBA_INTEGER,g.UNSIGNED_BYTE,
            new ImageData(new Uint8ClampedArray([255,127,64,128]),1,1));
        g.framebufferTexture2D(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0,g.TEXTURE_2D,integerTex,0);
        g.readPixels(0,0,1,1,g.RGBA_INTEGER,g.UNSIGNED_INT,rgba);
        g.pixelStorei(g.UNPACK_PREMULTIPLY_ALPHA_WEBGL,false);
        [rgba.join(),g.getError()].join()
    "#
        ),
        "128,64,32,128,0"
    );
    assert_eq!(
        e.console_eval(
            r#"
        g.bindFramebuffer(g.FRAMEBUFFER,null);
        g.clearColor(0,0,1,1);g.clear(g.COLOR_BUFFER_BIT);
        g.copyTexSubImage3D(target,0,0,0,0,-1,0,2,1);
        g.texSubImage3D(target,0,0,0,1,2,1,1,g.RGBA,g.UNSIGNED_BYTE,canvas);
        g.bindFramebuffer(g.FRAMEBUFFER,fb);
        [layer(0),layer(1),g.getError()].join()
    "#
        ),
        "1,2,3,4,0,0,255,255,0,0,255,255,0,0,255,255,0"
    );
}

#[test]
fn webgl2_depth_range_structure_tracks_draw_state_in_both_stages() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=1 height=1></canvas>",
        "browser_webgl2_depth_record.html",
    );
    assert_eq!(e.console_eval(r#"
        var g=document.querySelector('canvas').getContext('webgl2',{antialias:false});
        var p=g.createProgram();
        function attach(type,body){
            var s=g.createShader(type);
            g.shaderSource(s,'#version 300 es\nprecision highp float;'+body);
            g.compileShader(s);
            if(!g.getShaderParameter(s,g.COMPILE_STATUS)) throw Error(g.getShaderInfoLog(s));
            g.attachShader(p,s);
        }
        attach(g.VERTEX_SHADER,'out float n;float getNear(gl_DepthRangeParameters p){return p.near;}void main(){n=getNear(gl_DepthRange);gl_Position=vec4(0.,0.,0.,1.);gl_PointSize=1.;}');
        attach(g.FRAGMENT_SHADER,'in float n;out vec4 c;gl_DepthRangeParameters range(){return gl_DepthRange;}void main(){gl_DepthRangeParameters r=range();r.near=1.;c=vec4(n,r.far,r.diff,r.near);}');
        g.linkProgram(p);
        g.useProgram(p);
        var names=[];
        for(var i=0;i<g.getProgramParameter(p,g.ACTIVE_UNIFORMS);i++){
            names.push(g.getActiveUniform(p,i).name);
        }
        function draw(near,far){
            var pixel=new Uint8Array(4);
            g.depthRange(near,far);
            g.drawArrays(g.POINTS,0,1);
            g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,pixel);
            return pixel.join();
        }
        [names.sort(),g.getUniformLocation(p,'gl_DepthRange.diff')===null,
         draw(0,1),draw(0.2,0.8),draw(1,1),g.getError()].join()
    "#),"gl_DepthRange.diff,gl_DepthRange.far,gl_DepthRange.near,true,0,255,255,255,51,204,153,255,255,255,0,255,0");
}

#[test]
fn webgl2_shader_builtins_track_winding_limits_and_depth_range() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=1 height=1></canvas>",
        "browser_webgl2_builtins.html",
    );
    assert_eq!(e.console_eval(r#"
        var g=document.querySelector('canvas').getContext('webgl2',{antialias:false});
        var p=g.createProgram();
        function add(type,body){
          const shader=g.createShader(type);
          g.shaderSource(shader,'#version 300 es\n'+body);
          g.compileShader(shader);
          if(!g.getShaderParameter(shader,g.COMPILE_STATUS)) throw Error(g.getShaderInfoLog(shader));
          g.attachShader(p,shader);
        }
        add(g.VERTEX_SHADER,'out float n;void main(){n=gl_DepthRange.near;gl_Position=vec4(gl_VertexID==1?3.0:-1.0,gl_VertexID==2?3.0:-1.0,0.,1.);}');
        add(g.FRAGMENT_SHADER,'precision highp float;in float n;out vec4 c;void main(){c=vec4(gl_FrontFacing?1.:0.,n,gl_DepthRange.diff,float(gl_MaxVertexAttribs)/16.);}');
        g.linkProgram(p);g.useProgram(p);
        function draw(winding,near,far){
          const out=new Uint8Array(4);
          g.frontFace(winding);g.depthRange(near,far);g.drawArrays(g.TRIANGLES,0,3);
          g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,out);
          return out.join();
        }
        [draw(g.CCW,0.2,0.8),draw(g.CW,0.,1.),g.getError()].join()
    "#),"255,51,153,255,0,0,255,255,0");
}

#[test]
fn webgl2_fragment_discard_precedes_depth_and_occlusion() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=1 height=1></canvas>",
        "browser_webgl2_discard.html",
    );
    assert_eq!(e.console_eval(r#"
        var g=document.querySelector('canvas').getContext('webgl2',{antialias:false});
        var p=g.createProgram();
        function add(type,body){
          const shader=g.createShader(type);
          g.shaderSource(shader,'#version 300 es\n'+body);
          g.compileShader(shader);g.attachShader(p,shader);
        }
        add(g.VERTEX_SHADER,'void main(){gl_Position=vec4(0.,0.,0.,1.);}');
        add(g.FRAGMENT_SHADER,'precision highp float;uniform float d;out vec4 c;void main(){if(d<0.2){discard;} gl_FragDepth=d;c=vec4(gl_FragCoord.x,d,0.,1.);}');
        g.linkProgram(p);g.useProgram(p);g.enable(g.DEPTH_TEST);
        g.clearDepth(0.7);g.clear(g.DEPTH_BUFFER_BIT);
        var loc=g.getUniformLocation(p,'d');
        function draw(d){
          const out=new Uint8Array(4);
          g.uniform1f(loc,d);g.drawArrays(g.POINTS,0,1);
          g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,out);
          return out.join();
        }
        var q=g.createQuery();
        g.beginQuery(g.ANY_SAMPLES_PASSED,q);
        var discarded=draw(0.1);
        g.endQuery(g.ANY_SAMPLES_PASSED);
        [discarded,draw(0.9),draw(0.4),draw(0.6),g.getError()].join()
    "#),"0,0,0,0,0,0,0,0,128,102,0,255,128,102,0,255,0");
    e.tick();
    assert_eq!(e.console_eval("g.getQueryParameter(q,g.QUERY_RESULT)"), "0");
}

#[test]
fn webgl2_blit_canvas_planes_use_the_packed_depth_stencil_format() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=2 height=2></canvas>",
        "browser_webgl2_planes.html",
    );
    assert_eq!(
        e.console_eval(
            r#"
        var gl=document.querySelector('canvas').getContext('webgl2',{stencil:true,antialias:false});
        var fb=gl.createFramebuffer(), rb=gl.createRenderbuffer();
        gl.bindFramebuffer(gl.FRAMEBUFFER,fb);
        gl.bindRenderbuffer(gl.RENDERBUFFER,rb);
        gl.renderbufferStorage(gl.RENDERBUFFER,gl.DEPTH32F_STENCIL8,2,2);
        gl.framebufferRenderbuffer(gl.FRAMEBUFFER,gl.DEPTH_STENCIL_ATTACHMENT,gl.RENDERBUFFER,rb);
        gl.drawBuffers([gl.NONE]);gl.readBuffer(gl.NONE);
        var results=[gl.checkFramebufferStatus(gl.FRAMEBUFFER)===gl.FRAMEBUFFER_COMPLETE];
        function blit(mask){
            gl.blitFramebuffer(0,0,2,2,0,0,2,2,mask,gl.NEAREST);
            return gl.getError();
        }
        gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER,null);
        results.push(blit(gl.DEPTH_BUFFER_BIT),blit(gl.STENCIL_BUFFER_BIT));
        gl.bindFramebuffer(gl.READ_FRAMEBUFFER,null);
        gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER,fb);
        results.push(blit(gl.DEPTH_BUFFER_BIT|gl.STENCIL_BUFFER_BIT));
        gl.renderbufferStorage(gl.RENDERBUFFER,gl.DEPTH24_STENCIL8,2,2);
        results.push(blit(gl.DEPTH_BUFFER_BIT)===gl.INVALID_OPERATION);
        results.join()
    "#
        ),
        "true,0,0,0,true"
    );
}

#[test]
fn webgl2_scalar_conversions_precede_vao_and_framebuffer_validation() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=1 height=1></canvas>",
        "browser_webgl2_scalar_arguments.html",
    );
    assert_eq!(e.console_eval(r#"
        const g=document.querySelector('canvas').getContext('webgl2',{antialias:false});
        const p=g.createProgram(),order=[];
        function attach(type,src){
            const s=g.createShader(type);
            g.shaderSource(s,{toString(){g.getParameter(g.VERSION);return '#version 300 es\n'+src;}});
            g.compileShader(s);g.attachShader(p,s);
        }
        attach(g.VERTEX_SHADER,'void main(){gl_Position=vec4(0.,0.,0.,1.);gl_PointSize=1.;}');
        attach(g.FRAGMENT_SHADER,'precision highp float;layout(std140) uniform Paint{vec4 color;};out vec4 c;void main(){c=color;}');
        g.linkProgram(p);g.useProgram(p);
        const u=g.createBuffer(),vao=g.createVertexArray();
        g.bindBuffer(g.UNIFORM_BUFFER,u);
        g.bufferData(g.UNIFORM_BUFFER,new Float32Array([0,1,0,1]),g.STATIC_DRAW);
        const block=g.getUniformBlockIndex(p,{toString(){order.push('block');return 'Paint';}});
        g.uniformBlockBinding(p,block,2);
        g.bindBufferRange(g.UNIFORM_BUFFER,2,u,0,{valueOf(){order.push('size');g.bindVertexArray(vao);return 16;}});
        g.bindBuffer(g.ELEMENT_ARRAY_BUFFER,g.createBuffer());
        g.bufferData(g.ELEMENT_ARRAY_BUFFER,new Uint8Array([0]),g.STATIC_DRAW);
        g.bindVertexArray(null);
        g.bindFramebuffer(g.FRAMEBUFFER,g.createFramebuffer());
        g.drawElementsInstanced({valueOf(){order.push('mode');g.bindFramebuffer(g.FRAMEBUFFER,null);return g.POINTS;}},
            1,g.UNSIGNED_BYTE,0,{valueOf(){order.push('count');g.bindVertexArray(vao);return 1;}},
            {valueOf(){throw Error('extra argument');}});
        const pixel=new Uint8Array(4);
        g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,pixel);
        [order.join(),pixel.join(),g.getError()].join('|')
    "#), "block,size,mode,count|0,255,0,255|0");
    assert_eq!(e.console_eval(r#"
        order.length=0;
        const marker={};let caught=false;
        function arg(label,n){return {valueOf(){order.push(label);g.getParameter(g.VERSION);return n;}};}
        function* attachments(){order.push('list');yield arg('item',g.COLOR);}
        try {
            g.invalidateSubFramebuffer(arg('target',g.FRAMEBUFFER),attachments(),arg('x',0),
              {valueOf(){order.push('y');throw marker;}},arg('width',1),1);
        } catch(e){caught=e===marker;}
        g.vertexAttribPointer(0,2,g.FLOAT,{valueOf(){throw marker;}},0,0);
        [order.join(),caught,g.getError()].join('|')
    "#), "target,list,item,x,y|true|0");
}

#[test]
fn webgl2_numeric_lists_use_typed_views_or_convert_iterators_before_dispatch() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=1 height=1></canvas>",
        "browser_webgl2_numeric_lists.html",
    );
    assert_eq!(e.console_eval(r#"
        const gl=document.querySelector('canvas').getContext('webgl2',{antialias:false});
        const p=gl.createProgram();
        function attach(type,src) {
            const s=gl.createShader(type);
            gl.shaderSource(s,'#version 300 es\n'+src);
            gl.compileShader(s);
            gl.attachShader(p,s);
        }
        attach(gl.VERTEX_SHADER,'void main(){gl_Position=vec4(0.,0.,0.,1.);gl_PointSize=1.;}');
        attach(gl.FRAGMENT_SHADER,'precision highp float;uniform mat2 m;out vec4 c;void main(){c=vec4(m[0],m[1]);}');
        gl.linkProgram(p);gl.useProgram(p);
        const m=gl.getUniformLocation(p,'m');
        function* data(){
            yield 99;
            yield {valueOf(){gl.clearBufferfv(gl.COLOR,0,[1,0,0,1]);return 0;}};
            yield 1;yield 0;yield 1;yield 99;
        }
        function pixel(){
            const a=new Uint8Array(4);
            gl.readPixels(0,0,1,1,gl.RGBA,gl.UNSIGNED_BYTE,a);
            return a.join();
        }
        gl.uniformMatrix2fv(m,false,data(),{valueOf(){gl.getParameter(gl.VERSION);return 1;}},4);
        const before=pixel();
        gl.drawArrays(gl.POINTS,0,1);
        const draw=pixel();
        gl.clearBufferfv(gl.COLOR,0,new Set([1,.5,0,.25]));
        [before,draw,pixel(),gl.getError()].join('|')
    "#), "255,0,0,255|0,255,0,255|255,128,0,64|0");
    assert_eq!(
        e.console_eval(
            r#"
        const typed=new Uint32Array([4,3,2,1]);
        Object.defineProperty(typed,'length',{value:0});
        typed[Symbol.iterator]=()=>{throw Error('unexpected iterator');};
        gl.vertexAttribI4uiv(2,typed);
        const attr=()=>gl.getVertexAttrib(2,gl.CURRENT_VERTEX_ATTRIB).join();
        const first=attr();
        const other=new Uint8Array(4);
        other[Symbol.iterator]=function*(){yield* [1,2,3,4];};
        gl.vertexAttribI4iv(2,other);
        const marker={};
        let closed=false,caught=false,rejected=false;
        function* bad(){
            try{yield* [7,8,9,10];yield {valueOf(){throw marker;}};}
            finally{closed=true;}
        }
        try{gl.vertexAttribI4iv(2,bad());}catch(e){caught=e===marker;}
        try{gl.uniform1fv(null,{length:1,0:2});}catch(e){rejected=e instanceof TypeError;}
        [first,attr(),closed,caught,rejected,gl.getError()].join('|')
    "#
        ),
        "4,3,2,1|1,2,3,4|true|true|true|0"
    );
    assert_eq!(
        e.console_eval(
            r#"
        const results=[];
        for(const buffer of [new ArrayBuffer(24),new SharedArrayBuffer(24)]){
            const data=new Float32Array(buffer,4,4);
            data.set([1,0,1,1]);
            Object.defineProperty(data,'length',{value:0});
            data[Symbol.iterator]=()=>{throw Error('unexpected iterator');};
            gl.uniformMatrix2fv(m,false,data);
            results.push(gl.getUniform(p,m).join(),gl.getError());
            gl.vertexAttrib4fv(3,new Float32Array(buffer,4,3));
            results.push(gl.getError()===gl.INVALID_VALUE);
        }
        results.join('|')
    "#
        ),
        "1,0,1,1|0|true|1,0,1,1|0|true"
    );
}

#[test]
fn webgl2_sequence_conversions_run_before_gl_state_changes() {
    let (mut e, _) = canvas_render_px("<canvas></canvas>", "browser_webgl2_sequence.html");
    assert_eq!(
        e.console_eval(
            r#"
        var gl=document.querySelector('canvas').getContext('webgl2');
        gl.drawBuffers(new Set([gl.NONE]));
        var before=gl.getParameter(gl.DRAW_BUFFER0), closed=false, caught=false;
        var marker={};
        function* bad(){
            try {
                yield {valueOf(){gl.getParameter(gl.VERSION);throw marker;}};
            } finally {closed=true;}
        }
        try {gl.drawBuffers(bad());} catch(e) {caught=e===marker;}
        var after=gl.getParameter(gl.DRAW_BUFFER0);
        var rejected=false;
        try {gl.drawBuffers({0:gl.BACK,length:1});} catch(e) {rejected=e instanceof TypeError;}
        gl.drawBuffers(new Uint32Array([gl.BACK]));
        gl.invalidateFramebuffer(gl.FRAMEBUFFER,new Set([gl.COLOR]));
        var ok=gl.getError();
        gl.invalidateSubFramebuffer(gl.FRAMEBUFFER,new Set([gl.COLOR_ATTACHMENT0]),0,0,1,1);
        [before===gl.NONE,closed,caught,after===gl.NONE,rejected,
         gl.getParameter(gl.DRAW_BUFFER0)===gl.BACK,ok,gl.getError()===gl.INVALID_ENUM].join()
    "#
        ),
        "true,true,true,true,true,true,0,true"
    );
    assert_eq!(e.console_eval(r#"
        var p=gl.createProgram();
        function attach(type,src) {
            var s=gl.createShader(type);
            gl.shaderSource(s,'#version 300 es\n'+src);
            gl.compileShader(s);
            gl.attachShader(p,s);
        }
        attach(gl.VERTEX_SHADER,'uniform float u;out float v;void main(){v=u;gl_Position=vec4(0.);}');
        attach(gl.FRAGMENT_SHADER,'precision highp float;out vec4 c;void main(){c=vec4(1.);}');
        gl.transformFeedbackVaryings(p,new Set(['v']),gl.SEPARATE_ATTRIBS);
        gl.linkProgram(p);
        var ids=gl.getUniformIndices(p,new Set(['u']));
        [gl.getTransformFeedbackVarying(p,0).name,ids.length,
         gl.getActiveUniforms(p,new Set(ids),gl.UNIFORM_SIZE).join(),gl.getError()].join()
    "#),"v,1,1,0");
}

#[test]
fn webgl2_uniform_block_arrays_share_member_indices_and_keep_distinct_bindings() {
    let html = r#"<canvas width="1" height="1"></canvas><script>
        const g=document.querySelector('canvas').getContext('webgl2',{antialias:false});
        function shader(stage,src) {
            const s=g.createShader(stage);
            g.shaderSource(s,'#version 300 es\nprecision highp float;\n'+src);
            g.compileShader(s);
            if(!g.getShaderParameter(s,g.COMPILE_STATUS))throw Error(src+' '+g.getShaderInfoLog(s));
            return s;
        }
        function program(v,f) {
            const p=g.createProgram();
            g.attachShader(p,shader(g.VERTEX_SHADER,v+'void main(){gl_Position=vec4(0.,0.,0.,1.);gl_PointSize=1.;}'));
            g.attachShader(p,shader(g.FRAGMENT_SHADER,f));
            g.linkProgram(p);
            return p;
        }
        const block='layout(std140) uniform Paint {vec4 tint;float scale;} layer';
        const fs='; layout(std140) uniform Bias {vec4 bias;};uniform float amount;out vec4 c;'+
                 'void main(){c=amount*(layer[0].tint*layer[0].scale+layer[1].tint*layer[1].scale)+bias;}';
        const p=program(block+'[2];','const int N=1;'+block+'[N+1]'+fs);
        g.useProgram(p);
        const names=['Paint.tint','Paint.scale','bias','amount'];
        const ids=g.getUniformIndices(p,names);
        for(let i=0;i<3;i++) {
            const name=i<2?'Paint['+i+']':'Bias', b=g.getUniformBlockIndex(p,name);
            g.uniformBlockBinding(p,b,3+i);
            const u=g.createBuffer();
            g.bindBuffer(g.UNIFORM_BUFFER,u);
            const data=[[1,0,0,1,.25,0,0,0],[0,1,0,1,.5,0,0,0],[0,0,1,.25]][i];
            g.bufferData(g.UNIFORM_BUFFER,new Float32Array(data),g.STATIC_DRAW);
            g.bindBufferBase(g.UNIFORM_BUFFER,3+i,u);
        }
        g.uniform1f(g.getUniformLocation(p,'amount'),1);
        g.drawArrays(g.POINTS,0,1);
        const pixel=new Uint8Array(4);
        g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,pixel);
    </script>"#;
    let (mut e, _) = canvas_render_px(html, "browser_webgl2_block_members.html");
    assert_eq!(
        e.console_eval("[pixel.join(),g.getError()].join()"),
        "64,128,255,255,0"
    );
    assert_eq!(e.console_eval("[g.getProgramParameter(p,g.ACTIVE_UNIFORM_BLOCKS),g.getProgramParameter(p,g.ACTIVE_UNIFORMS)].join()"), "3,4");
    assert_eq!(
        e.console_eval("ids.map(i=>g.getActiveUniform(p,i).name).join()"),
        "Paint.tint,Paint.scale,bias,amount"
    );
    assert_eq!(
        e.console_eval("g.getActiveUniforms(p,ids,g.UNIFORM_BLOCK_INDEX).join()"),
        "0,0,2,-1"
    );
    assert_eq!(
        e.console_eval("g.getActiveUniforms(p,ids,g.UNIFORM_OFFSET).join()"),
        "0,16,0,-1"
    );
    assert_eq!(
        e.console_eval(
            r#"
        [0,1,2].map(i=>[
            g.getActiveUniformBlockName(p,i),
            g.getActiveUniformBlockParameter(p,i,g.UNIFORM_BLOCK_BINDING),
            g.getActiveUniformBlockParameter(p,i,g.UNIFORM_BLOCK_ACTIVE_UNIFORM_INDICES).join()
        ].join(':')).join('|')
    "#
        ),
        "Paint[0]:3:0,1|Paint[1]:4:0,1|Bias:5:2"
    );
    assert_eq!(
        e.console_eval(
            "[g.getActiveUniforms(p,[],g.FLOAT)===null,g.getError()===g.INVALID_ENUM].join()"
        ),
        "true,true"
    );
    assert_eq!(
        e.console_eval("g.getActiveUniforms(p,[],g.UNIFORM_SIZE).length"),
        "0"
    );
    assert_eq!(e.console_eval(r#"
        ['[1]','[3]',''].map(n=>g.getProgramParameter(program(block+n+';',block+'[2]'+fs),g.LINK_STATUS)).join()
    "#), "false,false,false");
    assert_eq!(e.console_eval("[g.getUniformBlockIndex(g.createProgram(),'Paint')===g.INVALID_INDEX,g.getError()===g.INVALID_OPERATION].join()"), "true,true");
}

#[test]
fn webgl2_array_returning_shader_helper_before_uniforms() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=1 height=1></canvas>",
        "browser_webgl2_array_helper.html",
    );
    assert_eq!(e.console_eval(r#"
        const g=document.querySelector('canvas').getContext('webgl2',{antialias:false});
        const p=g.createProgram();
        function attach(type,src) {
          const s=g.createShader(type);
          g.shaderSource(s,'#version 300 es\nprecision highp float;precision highp int;const uint N=2u;'+src);
          g.compileShader(s);
          if(!g.getShaderParameter(s,g.COMPILE_STATUS)) throw Error(g.getShaderInfoLog(s));
          g.attachShader(p,s);
        }
        attach(g.VERTEX_SHADER,'void main(){gl_Position=vec4(0.,0.,0.,1.);gl_PointSize=1.;}');
        attach(g.FRAGMENT_SHADER,
            'float[max(1,2)] reversePair(float[N]);'+
            'uniform float u;out vec4 c;'+
            'void main(){float[] v=reversePair(float[N](u,1.-u));c=vec4(v[0],v[1],0.,1.);}'+
            'float[N] reversePair(float a[1+1]){return float[N](a[1],a[0]);}');
        g.linkProgram(p);
        if(!g.getProgramParameter(p,g.LINK_STATUS)) throw Error(g.getProgramInfoLog(p));
        g.useProgram(p);
        g.uniform1f(g.getUniformLocation(p,'u'),.25);
        g.drawArrays(g.POINTS,0,1);
        const pixel=new Uint8Array(4);
        g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,pixel);
        [pixel.join(),g.getError()].join()
    "#), "191,64,0,255,0");
}

#[test]
fn webgl2_combined_uniform_capacity_matches_draw_and_reflection() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=1 height=1></canvas>",
        "browser_webgl2_combined_capacity.html",
    );
    assert_eq!(e.console_eval(r#"
        const g=document.querySelector('canvas').getContext('webgl2',{antialias:false});
        const p=g.createProgram();
        function attach(type,src) {
          const s=g.createShader(type);
          g.shaderSource(s,'#version 300 es\nprecision highp float;precision highp int;const uint N=2u;'+src);
          g.compileShader(s);
          if(!g.getShaderParameter(s,g.COMPILE_STATUS)) throw Error(g.getShaderInfoLog(s));
          g.attachShader(p,s);
        }
        function stage(vertex) {
          const prefix=vertex?'V':'F';
          const limit=g.getParameter(vertex?g.MAX_VERTEX_UNIFORM_BLOCKS:g.MAX_FRAGMENT_UNIFORM_BLOCKS);
          const vectors=g.getParameter(vertex?g.MAX_VERTEX_UNIFORM_VECTORS:g.MAX_FRAGMENT_UNIFORM_VECTORS);
          const size=g.getParameter(g.MAX_UNIFORM_BLOCK_SIZE)/16;
          const total=g.getParameter(vertex?g.MAX_COMBINED_VERTEX_UNIFORM_COMPONENTS:g.MAX_COMBINED_FRAGMENT_UNIFORM_COMPONENTS);
          if(total!==4*(vectors+size*limit)) throw Error('Inconsistent uniform limits');
          let body='uniform vec4 bank'+prefix+'['+vectors+'];layout(std140) uniform '+prefix+
            '{vec4 data['+size+'];} blocks'+prefix+'['+limit+'];';
          body+=vertex?'flat out vec4 value;':'flat in vec4 value;out vec4 c;';
          body+='void main(){int i='+(vertex?'gl_VertexID':'int(gl_FragCoord.x)')+
            '+1023;vec4 sum=bank'+prefix+'[i];';
          for(let j=0;j<limit;j++)body+='sum+=blocks'+prefix+'['+j+'].data[i];';
          body+=vertex?'value=sum;gl_Position=vec4(0.,0.,0.,1.);gl_PointSize=1.;}':'c=value+sum;}';
          attach(vertex?g.VERTEX_SHADER:g.FRAGMENT_SHADER,body);
        }
        stage(true);
        stage(false);
        g.linkProgram(p);
        if(!g.getProgramParameter(p,g.LINK_STATUS)) throw Error(g.getProgramInfoLog(p));
        g.useProgram(p);
        for(let j=0;j<24;++j){
          const data=new Float32Array(4096);
          data[4092+(j<12?0:1)]=(j%12+1)/128;
          const block=g.getUniformBlockIndex(p,(j<12?'V':'F')+'['+j%12+']');
          g.uniformBlockBinding(p,block,j);
          g.bindBufferBase(g.UNIFORM_BUFFER,j,g.createBuffer());
          g.bufferData(g.UNIFORM_BUFFER,data,g.STATIC_DRAW);
        }
        g.uniform4f(g.getUniformLocation(p,'bankV[1023]'),0,0,.25,0);
        g.uniform4f(g.getUniformLocation(p,'bankF[1023]'),0,0,0,1);
        g.drawArrays(g.POINTS,0,1);
        const pixel=new Uint8Array(4);
        g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,pixel);
        [g.getProgramParameter(p,g.ACTIVE_UNIFORM_BLOCKS),pixel.join(),g.getError()].join()
    "#), "24,155,155,64,255,0");
}

#[test]
fn webgl2_block_index_constants_allow_dynamic_member_reads() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=1 height=1></canvas>",
        "browser_webgl2_block_instance_indices.html",
    );
    assert_eq!(e.console_eval(r#"
        const g=document.querySelector('canvas').getContext('webgl2',{antialias:false});
        const p=g.createProgram();
        function attach(type,src) {
          const s=g.createShader(type);
          g.shaderSource(s,'#version 300 es\nprecision highp float;precision highp int;const uint N=2u;'+src);
          g.compileShader(s);
          if(!g.getShaderParameter(s,g.COMPILE_STATUS)) throw Error(g.getShaderInfoLog(s));
          g.attachShader(p,s);
        }
        attach(g.VERTEX_SHADER,'void main(){gl_Position=vec4(0.,0.,0.,1.);gl_PointSize=1.;}');
        attach(g.FRAGMENT_SHADER,
            'struct S{vec4 a;};layout(std140) uniform Params{vec4 v;vec4 w[2];S r[2];} b[3];'+
            'out vec4 c;void main(){const int K=1;int i=int(gl_FragCoord.x);'+
            'c=b[N-2u].v.yxzw+b[K].w[i]+b[1+1].r[i+1].a;}');
        g.linkProgram(p);
        if(!g.getProgramParameter(p,g.LINK_STATUS)) throw Error(g.getProgramInfoLog(p));
        g.useProgram(p);
        for(let j=0;j<3;j++){
          const data=new Float32Array(20);
          data.set([[0,.25,0,0],[0,.5,0,0],[0,0,.75,1]][j],[0,4,16][j]);
          g.uniformBlockBinding(p,g.getUniformBlockIndex(p,'Params['+j+']'),j);
          g.bindBufferBase(g.UNIFORM_BUFFER,j,g.createBuffer());
          g.bufferData(g.UNIFORM_BUFFER,data,g.STATIC_DRAW);
        }
        g.drawArrays(g.POINTS,0,1);
        const pixel=new Uint8Array(4);
        g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,pixel);
        [pixel.join(),g.getError()].join()
    "#), "64,128,191,255,0");
}

#[test]
fn webgl2_vertex_reads_ignore_shadowed_inputs() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=1 height=1></canvas>",
        "browser_webgl2_shadowed_inputs.html",
    );
    assert_eq!(
        e.console_eval(
            r#"
        const g=document.querySelector('canvas').getContext('webgl2',{antialias:false});
        const p=g.createProgram();
        function attach(type,src) {
          const s=g.createShader(type);
          g.shaderSource(s,'#version 300 es\nprecision highp float;precision highp int;'+src);
          g.compileShader(s);
          if(!g.getShaderParameter(s,g.COMPILE_STATUS)) throw Error(g.getShaderInfoLog(s));
          g.attachShader(p,s);
        }
        attach(g.VERTEX_SHADER,'layout(location=0) in vec4 pos;layout(location=3) in vec4 extra;'+
            'vec4 unused(){return extra+vec4(gl_InstanceID);}vec4 pass(vec4 extra){return extra;}'+
            'void main(){vec4 extra=pos;gl_Position=pass(extra);gl_PointSize=1.;}');
        attach(g.FRAGMENT_SHADER,'out vec4 c;void main(){c=vec4(0.,1.,0.,1.);}');
        g.linkProgram(p);
        if(!g.getProgramParameter(p,g.LINK_STATUS)) throw Error(g.getProgramInfoLog(p));
        g.useProgram(p);
        g.bindVertexArray(g.createVertexArray());
        g.bindBuffer(g.ARRAY_BUFFER,g.createBuffer());
        g.bufferData(g.ARRAY_BUFFER,new Float32Array([0,0,0,1]),g.STATIC_DRAW);
        g.vertexAttribPointer(0,4,g.FLOAT,false,0,0);
        g.enableVertexAttribArray(0);
        g.vertexAttribIPointer(3,4,g.INT,0,0);
        g.vertexAttribDivisor(3,1);
        g.enableVertexAttribArray(3);
        g.drawArraysInstanced(g.POINTS,0,1,1);
        const typed=g.getError();
        g.vertexAttribPointer(3,4,g.FLOAT,false,0,0);
        g.drawArraysInstanced(g.POINTS,0,1,2);
        const pixel=new Uint8Array(4);
        g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,pixel);
        [g.getProgramParameter(p,g.ACTIVE_ATTRIBUTES),g.getAttribLocation(p,'extra'),
         typed,g.getError(),pixel.join()].join()
    "#
        ),
        "1,-1,0,0,0,255,0,255"
    );
}

#[test]
fn webgl2_program_validation_tracks_active_sampler_arguments() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=1 height=1></canvas>",
        "browser_webgl2_active_samplers.html",
    );
    assert_eq!(e.console_eval(r#"
        const g=document.querySelector('canvas').getContext('webgl2',{antialias:false});
        const p=g.createProgram();
        function attach(type,src) {
          const s=g.createShader(type);
          g.shaderSource(s,'#version 300 es\nprecision highp float;precision highp int;const uint N=2u;'+src);
          g.compileShader(s);
          if(!g.getShaderParameter(s,g.COMPILE_STATUS)) throw Error(g.getShaderInfoLog(s));
          g.attachShader(p,s);
        }
        attach(g.VERTEX_SHADER,'uniform samplerCube sky;out vec4 v;'+
            'void main(){v=texture(sky,vec3(1.,0.,0.));gl_Position=vec4(0.,0.,0.,1.);gl_PointSize=1.;}');
        attach(g.FRAGMENT_SHADER,
            'struct S{sampler2D unused;sampler2D t[2];};uniform S data;in vec4 v;out vec4 c;'+
            'vec4 readT(S s){return texture(s.t[0],vec2(.5));}'+
            'vec4 nested(S x){return readT(x);}void main(){c=v+nested(data);}');
        g.linkProgram(p);
        if(!g.getProgramParameter(p,g.LINK_STATUS)) throw Error(g.getProgramInfoLog(p));
        const ids=g.getUniformIndices(p,['sky','data.t[0]','data.unused']);
        const status=()=>g.getProgramParameter(p,g.VALIDATE_STATUS);
        g.validateProgram(p);
        [g.getProgramParameter(p,g.ACTIVE_UNIFORMS),ids[0]!==ids[1],ids[2]===g.INVALID_INDEX,
         g.getUniformLocation(p,'data.unused')===null,g.getUniformLocation(p,'data.t[1]')===null,
         g.getActiveUniform(p,ids[1]).size,g.getActiveUniforms(p,[ids[1]],g.UNIFORM_SIZE)[0],
         status(),g.getProgramInfoLog(p).length>0,g.getError()].join()
    "#), "2,true,true,true,true,1,1,false,true,0");
    assert_eq!(e.console_eval(r#"
        g.useProgram(p);
        g.drawArrays(g.POINTS,0,1);
        const conflict=g.getError();
        const loc=g.getUniformLocation(p,'data.t[0]');
        g.uniform1i(loc,1);
        const previous=status();
        g.validateProgram(p);
        g.drawArrays(g.POINTS,0,1);
        [conflict===g.INVALID_OPERATION,previous,status(),g.getProgramInfoLog(p)==='',g.getError()].join()
    "#), "true,false,true,true,0");
    assert_eq!(
        e.console_eval(
            r#"
        g.uniform1i(loc,0);
        g.drawArrays(g.POINTS,0,1);
        const invalid=g.getError()===g.INVALID_OPERATION;
        const last=status();
        g.linkProgram(p);
        [invalid,last,status(),g.getError()].join()
    "#
        ),
        "true,true,false,0"
    );
}

#[test]
fn webgl2_sampler_arguments_and_output_arrays_select_distinct_attachments() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=1 height=1></canvas>",
        "browser_webgl2_sampler_output_arrays.html",
    );
    assert_eq!(e.console_eval(r#"
        const g=document.querySelector('canvas').getContext('webgl2',{antialias:false});
        const p=g.createProgram();
        function attach(type,src) {
          const s=g.createShader(type);
          g.shaderSource(s,'#version 300 es\nprecision highp float;precision highp int;const uint N=2u;'+src);
          g.compileShader(s);
          if(!g.getShaderParameter(s,g.COMPILE_STATUS)) throw Error(g.getShaderInfoLog(s));
          g.attachShader(p,s);
        }
        attach(g.VERTEX_SHADER,'void main(){gl_Position=vec4(0.,0.,0.,1.);gl_PointSize=1.;}');
        attach(g.FRAGMENT_SHADER,
            'uniform sampler2D t[2];layout(location=0) out vec4 c[2];'+
            'vec4 readT(sampler2D s){return texture(s,vec2(.5));}'+
            'void main(){const int K=1;c[N-1u]=readT(t[0u]);c[K-1]=readT(t[K]);c[0].b=c[K].r;}');
        g.linkProgram(p);
        if(!g.getProgramParameter(p,g.LINK_STATUS)) throw Error(g.getProgramInfoLog(p));
        g.useProgram(p);
        g.bindFramebuffer(g.FRAMEBUFFER,g.createFramebuffer());
        for(let i=0;i<2;i++){
          const rb=g.createRenderbuffer();
          g.bindRenderbuffer(g.RENDERBUFFER,rb);
          g.renderbufferStorage(g.RENDERBUFFER,g.RGBA8,1,1);
          g.framebufferRenderbuffer(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0+i,g.RENDERBUFFER,rb);
          g.activeTexture(g.TEXTURE0+3+i);
          g.bindTexture(g.TEXTURE_2D,g.createTexture());
          const data=new Uint8Array(i?[0,128,0,255]:[64,0,0,255]);
          g.texImage2D(g.TEXTURE_2D,0,g.RGBA8,1,1,0,g.RGBA,g.UNSIGNED_BYTE,data);
        }
        g.uniform1iv(g.getUniformLocation(p,'t'),new Int32Array([3,4]));
        g.drawBuffers([g.COLOR_ATTACHMENT0,g.COLOR_ATTACHMENT1]);
        g.drawArrays(g.POINTS,0,1);
        function read(i){
          const pixel=new Uint8Array(4);
          g.readBuffer(g.COLOR_ATTACHMENT0+i);
          g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,pixel);
          return pixel.join();
        }
        [g.getFragDataLocation(p,'c'),g.getFragDataLocation(p,'c[1]'),read(0),read(1),g.getError()].join()
    "#), "0,1,0,128,64,255,64,0,0,255,0");
}

#[test]
fn webgl2_nested_block_array_extents_match_uploaded_data() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=1 height=1></canvas>",
        "browser_webgl2_nested_arrays.html",
    );
    assert_eq!(e.console_eval(r#"
        const g=document.querySelector('canvas').getContext('webgl2',{antialias:false});
        const p=g.createProgram();
        function attach(type,src) {
          const s=g.createShader(type);
          g.shaderSource(s,'#version 300 es\nprecision highp float;precision highp int;const uint N=2u;'+src);
          g.compileShader(s);
          if(!g.getShaderParameter(s,g.COMPILE_STATUS)) throw Error(g.getShaderInfoLog(s));
          g.attachShader(p,s);
        }
        attach(g.VERTEX_SHADER,'void main(){gl_Position=vec4(0.,0.,0.,1.);gl_PointSize=1.;}');
        attach(g.FRAGMENT_SHADER,'struct S{vec4 tint[N+1u];};layout(std140) uniform Params {S items[N];vec4[1+1] bias;};out vec4 c;void main(){c=items[1].tint[2]+bias[1];}');
        g.linkProgram(p);
        g.useProgram(p);
        const block=g.getUniformBlockIndex(p,'Params');
        const ids=g.getUniformIndices(p,['items[0].tint[0]','items[1].tint[0]','bias[0]']);
        const buf=new Float32Array(32);
        buf.set([.25,0,.75,0],20);
        buf.set([0,.5,0,1],28);
        g.bindBufferBase(g.UNIFORM_BUFFER,0,g.createBuffer());
        g.bufferData(g.UNIFORM_BUFFER,buf,g.STATIC_DRAW);
        g.drawArrays(g.POINTS,0,1);
        const pixel=new Uint8Array(4);
        g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,pixel);
        [g.getActiveUniformBlockParameter(p,block,g.UNIFORM_BLOCK_DATA_SIZE),
         g.getActiveUniforms(p,ids,g.UNIFORM_OFFSET).join(),
         g.getActiveUniforms(p,ids,g.UNIFORM_SIZE).join(),
         g.getActiveUniforms(p,ids,g.UNIFORM_ARRAY_STRIDE).join(),pixel.join(),g.getError()].join()
    "#), "128,0,48,96,3,3,2,16,16,16,64,128,191,255,0");
}

#[test]
fn webgl2_uniform_layout_defaults_match_matrix_upload_and_reflection() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=1 height=1></canvas>",
        "browser_webgl2_layout_defaults.html",
    );
    assert_eq!(e.console_eval(r#"
        const g=document.querySelector('canvas').getContext('webgl2',{antialias:false});
        const p=g.createProgram();
        function attach(type,src) {
          const s=g.createShader(type);
          g.shaderSource(s,'#version 300 es\nprecision highp float;'+src);
          g.compileShader(s);
          if(!g.getShaderParameter(s,g.COMPILE_STATUS)) throw Error(g.getShaderInfoLog(s));
          g.attachShader(p,s);
        }
        attach(g.VERTEX_SHADER,'layout(location=010) in vec4 pos;void main(){gl_Position=pos;gl_PointSize=1.;}');
        attach(g.FRAGMENT_SHADER,
          'layout(row_major) uniform;layout(std140) uniform;'+
          'layout(std140) uniform A{mat2x3 a;float k;};'+
          'layout(column_major) uniform B{mat2x3 b;};'+
          'uniform C{mat2x3 c;};layout(column_major) uniform;uniform D{mat2x3 d;};'+
          'layout(location=0x0) out vec4 color;void main(){color=vec4(a[1][2],b[1][2],c[1][2],d[1][2]);}');
        g.linkProgram(p);
        g.useProgram(p);
        g.vertexAttrib4f(8,0,0,0,1);
        const ids=g.getUniformIndices(p,['a','b','c','d','k']);
        const order=g.getActiveUniforms(p,ids,g.UNIFORM_IS_ROW_MAJOR);
        const sizes=[];
        for(let i=0;i<4;i++){
          const idx=g.getUniformBlockIndex(p,'ABCD'[i]);
          const size=g.getActiveUniformBlockParameter(p,idx,g.UNIFORM_BLOCK_DATA_SIZE);
          sizes.push(size);
          const data=new Float32Array(size/4);
          data[i%2?6:9]=(i+1)*.25;
          g.uniformBlockBinding(p,idx,i);
          g.bindBufferBase(g.UNIFORM_BUFFER,i,g.createBuffer());
          g.bufferData(g.UNIFORM_BUFFER,data,g.STATIC_DRAW);
        }
        g.drawArrays(g.POINTS,0,1);
        const pixel=new Uint8Array(4);
        g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,pixel);
        [g.getAttribLocation(p,'pos'),order.join(),sizes.join(),pixel.join(),g.getError()].join()
    "#), "8,true,false,true,false,false,64,32,48,32,64,128,191,255,0");
}

#[test]
fn webgl2_std140_array_matrix_and_integer_reflection_matches_rendering() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=1 height=1></canvas>",
        "browser_webgl2_std140.html",
    );
    assert_eq!(e.console_eval(r#"
        var g=document.querySelector('canvas').getContext('webgl2'),p=g.createProgram();
        function add(stage,source){
          const shader=g.createShader(stage);
          g.shaderSource(shader,'#version 300 es\n'+source);
          g.compileShader(shader);
          if(!g.getShaderParameter(shader,g.COMPILE_STATUS))throw Error(g.getShaderInfoLog(shader));
          g.attachShader(p,shader);
        }
        add(g.VERTEX_SHADER,'void main(){gl_Position=vec4(0.,0.,0.,1.);}');
        add(g.FRAGMENT_SHADER,'precision highp float;layout(std140) uniform Colors{mat2 m;float scale[2];uint blue;bool opaque;}; out vec4 c;void main(){c=vec4(m*vec2(scale[0],scale[1]),float(blue)/255.,opaque?1.:0.);}');
        g.linkProgram(p);g.useProgram(p);
        var index=g.getUniformBlockIndex(p,'Colors');
        var ids=g.getUniformIndices(p,['m','scale','blue','opaque']);
        function info(key){return g.getActiveUniforms(p,ids,key).join()}
        function block(key){return g.getActiveUniformBlockParameter(p,index,key)}
        [info(g.UNIFORM_OFFSET),info(g.UNIFORM_ARRAY_STRIDE),info(g.UNIFORM_MATRIX_STRIDE),
          info(g.UNIFORM_SIZE),block(g.UNIFORM_BLOCK_DATA_SIZE),
          block(g.UNIFORM_BLOCK_ACTIVE_UNIFORM_INDICES).join(),
          block(g.UNIFORM_BLOCK_REFERENCED_BY_VERTEX_SHADER),
          block(g.UNIFORM_BLOCK_REFERENCED_BY_FRAGMENT_SHADER),g.getError()].join()
    "#),"0,32,64,68,0,16,0,0,16,0,0,0,1,2,1,1,80,0,1,2,3,false,true,0");
    assert_eq!(
        e.console_eval(
            r#"
        var data=new Float32Array(20),words=new Uint32Array(data.buffer);
        data[1]=1;data[4]=1;data[8]=0.25;data[12]=0.75;
        words[16]=37;words[17]=1;
        var b=g.createBuffer();g.bindBuffer(g.UNIFORM_BUFFER,b);
        g.bufferData(g.UNIFORM_BUFFER,data,g.STATIC_DRAW);
        g.bindBufferBase(g.UNIFORM_BUFFER,0,b);
        g.drawArrays(g.POINTS,0,1);
        var out=new Uint8Array(4);g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,out);
        [out.join(),g.getError()].join()
    "#
        ),
        "191,64,37,255,0"
    );
    assert_eq!(e.console_eval(r#"
        p=g.createProgram();
        add(g.VERTEX_SHADER,'void main(){gl_Position=vec4(0.,0.,0.,1.);}');
        add(g.FRAGMENT_SHADER,'precision highp float;layout(std140,row_major) uniform Mixed{mat2x3 a;layout(column_major) mat2x3 b;};out vec4 c;void main(){c=vec4(a[1],b[1][2]);}');
        g.linkProgram(p);g.useProgram(p);
        index=g.getUniformBlockIndex(p,'Mixed');
        ids=g.getUniformIndices(p,['a','b']);
        data=new Float32Array(20);
        data[1]=0.25;data[5]=0.5;data[9]=0.75;data[18]=1;
        g.bufferData(g.UNIFORM_BUFFER,data,g.STATIC_DRAW);
        g.drawArrays(g.POINTS,0,1);
        g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,out);
        [info(g.UNIFORM_IS_ROW_MAJOR),info(g.UNIFORM_OFFSET),
         block(g.UNIFORM_BLOCK_DATA_SIZE),out.join(),g.getError()].join()
    "#),"true,false,0,48,80,64,128,191,255,0");
    assert_eq!(
        e.console_eval(
            r#"
        p=g.createProgram();
        add(g.VERTEX_SHADER,'void main(){gl_Position=vec4(0.,0.,0.,1.);}');
        add(g.FRAGMENT_SHADER,`precision highp float;
            precision highp int;
            layout(std140) uniform Transform { mat2 basis; uint key; };
            out vec4 color;
            vec2 solve(mat2 m) {
                if (determinant(m)==0.) return vec2(0.);
                return inverse(m)*vec2(1.);
            }
            void main() {
                bool matchKey=clamp(key,1u,4294967293u)==4294967293u;
                color=vec4(mix(vec2(0.),solve(basis),bvec2(matchKey)),0.,1.);
            }`);
        g.linkProgram(p);
        if(!g.getProgramParameter(p,g.LINK_STATUS)) throw Error(g.getProgramInfoLog(p));
        g.useProgram(p);
        data=new Float32Array(12);
        data[0]=2;data[5]=4;
        new Uint32Array(data.buffer)[8]=4294967295;
        g.bufferData(g.UNIFORM_BUFFER,data,g.STATIC_DRAW);
        g.drawArrays(g.POINTS,0,1);
        g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,out);
        [out.join(),g.getError()].join()
    "#
        ),
        "128,64,0,255,0"
    );
}

#[test]
fn webgl2_flat_uint_varying_retains_provoking_vertex_and_feedback_bits() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=1 height=1></canvas>",
        "browser_webgl2_flat_integer.html",
    );
    assert_eq!(e.console_eval(r#"
        var g=document.querySelector('canvas').getContext('webgl2'),p=g.createProgram();
        function stage(type,source){
          const s=g.createShader(type);g.shaderSource(s,'#version 300 es\n'+source);
          g.compileShader(s);g.attachShader(p,s);
        }
        stage(g.VERTEX_SHADER,'layout(location=0) in vec2 pos;layout(location=1) in uint id;flat out uint value;void main(){value=id;gl_Position=vec4(pos,0.,1.);}');
        stage(g.FRAGMENT_SHADER,'precision highp float;flat in uint value;out highp uvec4 outColor;void main(){outColor=uvec4(value,0u,0u,1u);}');
        g.transformFeedbackVaryings(p,['value'],g.SEPARATE_ATTRIBS);
        g.linkProgram(p);g.useProgram(p);
        g.bindBuffer(g.ARRAY_BUFFER,g.createBuffer());
        g.bufferData(g.ARRAY_BUFFER,new Float32Array([-1,-1,3,-1,-1,3]),g.STATIC_DRAW);
        g.vertexAttribPointer(0,2,g.FLOAT,false,0,0);g.enableVertexAttribArray(0);
        g.bindBuffer(g.ARRAY_BUFFER,g.createBuffer());
        g.bufferData(g.ARRAY_BUFFER,new Uint32Array([7,4294967295,16777217]),g.STATIC_DRAW);
        g.vertexAttribIPointer(1,1,g.UNSIGNED_INT,0,0);g.enableVertexAttribArray(1);
        g.bindFramebuffer(g.FRAMEBUFFER,g.createFramebuffer());
        var r=g.createRenderbuffer();g.bindRenderbuffer(g.RENDERBUFFER,r);
        g.renderbufferStorage(g.RENDERBUFFER,g.RGBA32UI,1,1);
        g.framebufferRenderbuffer(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0,g.RENDERBUFFER,r);
        var b=g.createBuffer(),t=g.TRANSFORM_FEEDBACK_BUFFER;
        g.bindBuffer(t,b);g.bufferData(t,12,g.STREAM_READ);
        g.bindBufferBase(t,0,b);g.beginTransformFeedback(g.TRIANGLES);
        g.drawArrays(g.TRIANGLES,0,3);g.endTransformFeedback();
        var data=new Uint32Array(3),pixel=new Uint32Array(4);
        g.getBufferSubData(t,0,data);
        g.readPixels(0,0,1,1,g.RGBA_INTEGER,g.UNSIGNED_INT,pixel);
        [g.getTransformFeedbackVarying(p,0).type===g.UNSIGNED_INT,data.join(),pixel.join(),g.getError()].join()
    "#),"true,7,4294967295,16777217,16777217,0,0,1,0");
}

#[test]
fn webgl2_depth_sampler_compares_before_filtering() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=1 height=1></canvas>",
        "browser_webgl2_shadow.html",
    );
    assert_eq!(e.console_eval(r#"
        var g=document.querySelector('canvas').getContext('webgl2'),p=g.createProgram();
        function stage(type,source){
            const s=g.createShader(type);g.shaderSource(s,'#version 300 es\n'+source);
            g.compileShader(s);
            if(!g.getShaderParameter(s,g.COMPILE_STATUS))throw Error(g.getShaderInfoLog(s));
            g.attachShader(p,s);
        }
        stage(g.VERTEX_SHADER,'layout(location=0) in vec2 pos;void main(){gl_Position=vec4(pos,0.,1.);}');
        stage(g.FRAGMENT_SHADER,'precision highp float;uniform highp sampler2DShadow depthMap;out vec4 c;void main(){float a=texture(depthMap,vec3(0.25,0.5,0.4));float b=texture(depthMap,vec3(0.75,0.5,0.4));float m=texture(depthMap,vec3(0.5,0.5,0.4));c=vec4(a,b,m,1.);}');
        g.linkProgram(p);g.useProgram(p);
        g.bindBuffer(g.ARRAY_BUFFER,g.createBuffer());
        g.bufferData(g.ARRAY_BUFFER,new Float32Array([-1,-1,3,-1,-1,3]),g.STATIC_DRAW);
        g.vertexAttribPointer(0,2,g.FLOAT,false,0,0);g.enableVertexAttribArray(0);
        var t=g.TEXTURE_2D;
        g.bindTexture(t,g.createTexture());
        g.texImage2D(t,0,g.DEPTH_COMPONENT16,2,1,0,g.DEPTH_COMPONENT,g.UNSIGNED_SHORT,new Uint16Array([0,65535]));
        g.texParameteri(t,g.TEXTURE_MIN_FILTER,g.LINEAR);
        g.texParameteri(t,g.TEXTURE_MAG_FILTER,g.LINEAR);
        g.drawArrays(g.TRIANGLES,0,3);
        var wrongMode=g.getError();
        g.texParameteri(t,g.TEXTURE_COMPARE_MODE,g.COMPARE_REF_TO_TEXTURE);
        function sample(){
            g.drawArrays(g.TRIANGLES,0,3);
            const px=new Uint8Array(4);
            g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,px);
            return px.join();
        }
        var first=sample();
        var s=g.createSampler();
        g.samplerParameteri(s,g.TEXTURE_COMPARE_MODE,g.COMPARE_REF_TO_TEXTURE);
        g.samplerParameteri(s,g.TEXTURE_COMPARE_FUNC,g.GREATER);
        g.samplerParameteri(s,g.TEXTURE_MIN_FILTER,g.LINEAR);
        g.bindSampler(0,s);
        [wrongMode,first,sample(),g.getError()].join()
    "#),"1282,0,255,128,255,255,0,128,255,0");
}

#[test]
fn webgl2_buffer_source_overloads_preserve_view_bounds() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=1 height=1></canvas>",
        "browser_webgl2_buffer_source.html",
    );
    assert_eq!(
        e.console_eval(
            r#"
        var g=document.querySelector('canvas').getContext('webgl2'),a=g.ARRAY_BUFFER;
        g.bindBuffer(a,g.createBuffer());
        g.bufferData(a,'5.8',g.STATIC_DRAW);
        var size=g.getBufferParameter(a,g.BUFFER_SIZE);
        var bytes=new Uint8Array([90,1,2,3,4,91]),src=new DataView(bytes.buffer,1,4);
        Object.defineProperty(src,'byteLength',{value:10000});
        g.bufferData(a,src,g.STATIC_DRAW);
        g.bufferSubData(a,1,new Uint8Array([8,9]).buffer);
        var dst=new Uint8Array([88,0,0,0,0,77]);
        g.getBufferSubData(a,0,new DataView(dst.buffer,1,4));
        [size,g.getBufferParameter(a,g.BUFFER_SIZE),dst.join(),g.getError()].join()
    "#
        ),
        "5,4,88,1,8,9,4,77,0"
    );
    assert_eq!(
        e.console_eval(
            r#"
        var shared=new Uint16Array(new SharedArrayBuffer(8));
        shared.set([11,22,33,44]);
        g.bufferData(a,shared.buffer,g.DYNAMIC_DRAW);
        var rawSize=g.getBufferParameter(a,g.BUFFER_SIZE);
        g.bufferData(a,shared,g.DYNAMIC_DRAW,1,2);
        var result=new Uint16Array(2);
        g.getBufferSubData(a,0,result);
        [rawSize,g.getBufferParameter(a,g.BUFFER_SIZE),result.join(),g.getError()].join()
    "#
        ),
        "8,4,22,33,0"
    );
}

#[test]
fn webgl2_matrix_varying_writes_reach_both_draw_buffers() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=2 height=1></canvas>",
        "browser_webgl2_matrix_branches.html",
    );
    assert_eq!(
        e.console_eval(
            r#"
        const g=document.querySelector('canvas').getContext('webgl2',{antialias:false});
        const p=g.createProgram();
        function add(stage,body){
            const s=g.createShader(stage);
            g.shaderSource(s,'#version 300 es\nprecision highp float;'+body);
            g.compileShader(s);
            if(!g.getShaderParameter(s,g.COMPILE_STATUS))throw Error(g.getShaderInfoLog(s));
            g.attachShader(p,s);
        }
        add(g.VERTEX_SHADER,`out mat2 m;
            void main(){
                gl_Position=vec4(float(gl_VertexID)-0.5,0.,0.,1.);
                gl_PointSize=1.;
                m=mat2(1.);
                if(gl_VertexID==1){
                    vec2 saved=m[0];
                    m[0].xy=m[1];
                    m[1]=saved;
                }
            }`);
        add(g.FRAGMENT_SHADER,`in mat2 m;
            layout(location=0) out vec4 a;
            layout(location=1) out vec4 b;
            void main(){a=vec4(m[0],0.,1.);b=vec4(m[1],0.,1.);}`);
        g.linkProgram(p);
        if(!g.getProgramParameter(p,g.LINK_STATUS))throw Error(g.getProgramInfoLog(p));
        g.useProgram(p);
        g.bindFramebuffer(g.FRAMEBUFFER,g.createFramebuffer());
        const attachments=[g.COLOR_ATTACHMENT0,g.COLOR_ATTACHMENT1];
        for(const attachment of attachments){
            const texture=g.createTexture();
            g.bindTexture(g.TEXTURE_2D,texture);
            g.texStorage2D(g.TEXTURE_2D,1,g.RGBA8,2,1);
            g.framebufferTexture2D(g.FRAMEBUFFER,attachment,g.TEXTURE_2D,texture,0);
        }
        g.drawBuffers(attachments);
        g.drawArrays(g.POINTS,0,2);
        const pixels=attachments.map(attachment=>{
            const bytes=new Uint8Array(8);
            g.readBuffer(attachment);
            g.readPixels(0,0,2,1,g.RGBA,g.UNSIGNED_BYTE,bytes);
            return bytes.join();
        });
        [pixels[0],pixels[1],g.getError()].join('|')
    "#
        ),
        "255,0,0,255,0,255,0,255|0,255,0,255,255,0,0,255|0"
    );
}

#[test]
fn webgl2_matrix_attributes_use_consecutive_locations_and_varying_columns() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=1 height=1></canvas>",
        "browser_webgl2_matrix_columns.html",
    );
    assert_eq!(e.console_eval(r#"
        var g=document.querySelector('canvas').getContext('webgl2'),p=g.createProgram();
        function add(type,source){
            const s=g.createShader(type);
            g.shaderSource(s,'#version 300 es\n'+source);
            g.compileShader(s);
            if(!g.getShaderParameter(s,g.COMPILE_STATUS))throw Error(g.getShaderInfoLog(s));
            g.attachShader(p,s);
        }
        add(g.VERTEX_SHADER,'in vec2 pos;in mat2x3 m;out mat2x3 v;void main(){gl_Position=vec4(pos,0.,1.);v=m;}');
        add(g.FRAGMENT_SHADER,'precision highp float;in mat2x3 v;out vec4 c;void main(){c=vec4(v[0].x,v[1].y,v[0].z,v[1].z);}');
        g.bindAttribLocation(p,4,'m');g.bindAttribLocation(p,5,'pos');
        g.linkProgram(p);var overlap=g.getProgramParameter(p,g.LINK_STATUS);
        g.bindAttribLocation(p,0,'pos');g.linkProgram(p);g.useProgram(p);
        g.bindBuffer(g.ARRAY_BUFFER,g.createBuffer());
        g.bufferData(g.ARRAY_BUFFER,new Float32Array([-1,-1,3,-1,-1,3]),g.STATIC_DRAW);
        g.vertexAttribPointer(0,2,g.FLOAT,false,0,0);g.enableVertexAttribArray(0);
        g.vertexAttrib3f(4,1,0,0.5);
        g.vertexAttrib3f(5,0,0.25,1);
        g.drawArrays(g.TRIANGLES,0,3);
        var px=new Uint8Array(4);g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,px);
        [overlap,g.getAttribLocation(p,'m'),g.getProgramParameter(p,g.ACTIVE_ATTRIBUTES),
         g.getActiveAttrib(p,1).type===g.FLOAT_MAT2x3,px.join(),g.getError()].join()
    "#),"false,4,2,true,255,64,128,255,0");
}

#[test]
fn webgl2_clipped_triangle_preserves_multiple_varyings_and_flat_id() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=2 height=2></canvas>",
        "browser_webgl2_varyings.html",
    );
    assert_eq!(e.console_eval(r#"
        var g=document.querySelector('canvas').getContext('webgl2',{antialias:false});
        function link(fragment) {
            const p=g.createProgram();
            function stage(type,source){
                const s=g.createShader(type);
                g.shaderSource(s,'#version 300 es\n'+source);
                g.compileShader(s);
                if(!g.getShaderParameter(s,g.COMPILE_STATUS))throw Error(g.getShaderInfoLog(s));
                g.attachShader(p,s);
            }
            stage(g.VERTEX_SHADER,'in vec4 pos;out float u;flat out uint id;out vec2 v;void main(){gl_Position=pos;u=gl_VertexID==1?1.:0.;v=vec2(0.,gl_VertexID==2?1.:0.);id=uint(gl_VertexID);}');
            stage(g.FRAGMENT_SHADER,fragment);
            g.linkProgram(p);
            return p;
        }
        var src='precision highp float;in vec2 v;in float u;flat in uint id;out vec4 c;void main(){c=vec4(u,v.y,float(id)*0.5,1.);}';
        var p=link(src);g.useProgram(p);
        var i=g.getAttribLocation(p,'pos');
        g.bindBuffer(g.ARRAY_BUFFER,g.createBuffer());
        g.bufferData(g.ARRAY_BUFFER,new Float32Array([-1,-1,0,1,6,-2,0,2,-4,12,0,4]),g.STATIC_DRAW);
        g.vertexAttribPointer(i,4,g.FLOAT,false,0,0);g.enableVertexAttribArray(i);
        g.drawArrays(g.TRIANGLES,0,3);
        var px=new Uint8Array(4);
        g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,px);
        [px.join(),g.getParameter(g.MAX_VARYING_VECTORS),g.getParameter(g.MAX_VERTEX_OUTPUT_COMPONENTS),
         g.getParameter(g.MAX_FRAGMENT_INPUT_COMPONENTS),g.getError(),
         g.getProgramParameter(link(src.replace('in float u','flat in float u')),g.LINK_STATUS)].join()
    "#),"19,9,255,255,32,128,128,0,false");
}

#[test]
fn webgl2_vertex_texture_units_offsets_and_cross_stage_validation() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=1 height=1></canvas>",
        "browser_webgl2_vertex_texture.html",
    );
    assert_eq!(e.console_eval(r#"
        var g=document.querySelector('canvas').getContext('webgl2'),p=g.createProgram();
        function add(stage,src) {
            const shader=g.createShader(stage);
            g.shaderSource(shader,'#version 300 es\n'+src);
            g.compileShader(shader);
            if (!g.getShaderParameter(shader,g.COMPILE_STATUS)) throw Error(g.getShaderInfoLog(shader));
            g.attachShader(p,shader);
        }
        add(g.VERTEX_SHADER,'layout(location=0) in vec2 pos;uniform sampler2D images[2];out vec4 tint;void main(){gl_Position=vec4(pos,0.,1.);vec4 a=texelFetchOffset(images[1],ivec2(0),0,ivec2(1,0));vec4 b=texture(images[0],vec2(0.25));tint=vec4(a.r,b.g,a.b,1.);}');
        add(g.FRAGMENT_SHADER,'precision highp float;in vec4 tint;uniform samplerCube cube;out vec4 result;void main(){result=tint*texture(cube,vec3(1.,0.,0.)).a;}');
        g.transformFeedbackVaryings(p,['tint'],g.SEPARATE_ATTRIBS);
        g.linkProgram(p);
        if(!g.getProgramParameter(p,g.LINK_STATUS))throw Error(g.getProgramInfoLog(p));
        g.useProgram(p);
        var loc=g.getUniformLocation(p,'images[0]'),last=g.getUniformLocation(p,'images[1]');
        g.uniform1iv(loc,new Int32Array([30,31]));
        g.uniform1i(last,32);
        var bad=g.getError();
        g.activeTexture(g.TEXTURE0+32);
        [g.getParameter(g.MAX_VERTEX_TEXTURE_IMAGE_UNITS),g.getParameter(g.MAX_TEXTURE_IMAGE_UNITS),
         g.getParameter(g.MAX_COMBINED_TEXTURE_IMAGE_UNITS),bad,g.getUniform(p,last),g.getError()].join()
    "#),"16,16,32,1281,31,1280");
    assert_eq!(e.console_eval(r#"
        var target=g.TEXTURE_2D;
        function upload(unit,pixels) {
            g.activeTexture(g.TEXTURE0+unit);
            const tex=g.createTexture();g.bindTexture(target,tex);
            g.texParameteri(target,g.TEXTURE_MIN_FILTER,g.NEAREST);
            g.texParameteri(target,g.TEXTURE_MAG_FILTER,g.NEAREST);
            g.texImage2D(target,0,g.RGBA8,2,1,0,g.RGBA,g.UNSIGNED_BYTE,new Uint8Array(pixels));
            return tex;
        }
        upload(30,[0,255,0,255,0,0,0,255]);
        var source=upload(31,[0,0,0,255,255,0,0,255]);
        g.bindBuffer(g.ARRAY_BUFFER,g.createBuffer());
        g.bufferData(g.ARRAY_BUFFER,new Float32Array([-1,-1,3,-1,-1,3]),g.STATIC_DRAW);
        g.vertexAttribPointer(0,2,g.FLOAT,false,0,0);g.enableVertexAttribArray(0);
        var t=g.TRANSFORM_FEEDBACK_BUFFER,b=g.createBuffer();
        g.bindBuffer(t,b);g.bufferData(t,48,g.STREAM_READ);g.bindBufferBase(t,0,b);
        g.beginTransformFeedback(g.TRIANGLES);g.drawArrays(g.TRIANGLES,0,3);g.endTransformFeedback();
        var data=new Float32Array(12),pixel=new Uint8Array(4);
        g.getBufferSubData(t,0,data);
        g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,pixel);
        [pixel.join(),data.join(),g.getError()].join()
    "#),"255,255,0,255,1,1,0,1,1,1,0,1,1,1,0,1,0");
    assert_eq!(
        e.console_eval(
            r#"
        var cube=g.getUniformLocation(p,'cube');
        g.uniform1i(cube,31);
        g.drawArrays(g.TRIANGLES,0,3);
        var conflict=g.getError();
        g.uniform1i(cube,0);
        g.bindFramebuffer(g.FRAMEBUFFER,g.createFramebuffer());
        g.framebufferTexture2D(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0,target,source,0);
        g.drawArrays(g.TRIANGLES,0,3);
        var feedback=g.getError();
        g.texParameteri(target,g.TEXTURE_MIN_FILTER,g.NEAREST_MIPMAP_NEAREST);
        g.drawArrays(g.TRIANGLES,0,3);
        var incomplete=g.getError();
        g.texParameteri(target,g.TEXTURE_MIN_FILTER,g.NEAREST);
        g.drawBuffers([g.NONE]);
        g.drawArrays(g.TRIANGLES,0,3);
        [conflict,feedback,incomplete,g.getError()].join()
    "#
        ),
        "1282,1282,0,1282"
    );
}

#[test]
fn webgl2_compressed_texture_formats_and_block_uploads() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=1 height=2></canvas>",
        "browser_webgl2_blocks.html",
    );
    assert_eq!(e.console_eval(r#"
        var g=document.querySelector('canvas').getContext('webgl2',{antialias:false});
        var target=g.TEXTURE_2D, f=0x83f0, redBlue=new Uint8Array([0,248,31,0,0,0,85,85]);
        g.bindTexture(target,g.createTexture());
        g.compressedTexImage2D(target,0,f,4,4,0,redBlue);
        var checks=[g.getError()===g.INVALID_ENUM,g.getParameter(g.COMPRESSED_TEXTURE_FORMATS).length];
        var ext=g.getExtension('webgl_compressed_texture_s3tc');
        checks.push(ext===g.getExtension('WEBGL_compressed_texture_s3tc'),
          ext.COMPRESSED_RGB_S3TC_DXT1_EXT===f,g.getParameter(g.COMPRESSED_TEXTURE_FORMATS).length);
        var p=g.createProgram();
        function shader(type,source) {
          let s=g.createShader(type);g.shaderSource(s,'#version 300 es\n'+source);
          g.compileShader(s);g.attachShader(p,s);
        }
        shader(g.VERTEX_SHADER,'in vec2 pos;void main(){gl_Position=vec4(pos,0.,1.);}');
        shader(g.FRAGMENT_SHADER,'precision highp float;uniform sampler2D tex;out vec4 c;void main(){c=texture(tex,gl_FragCoord.xy*vec2(1.,.5));}');
        g.linkProgram(p);g.useProgram(p);
        g.bindBuffer(g.ARRAY_BUFFER,g.createBuffer());
        g.bufferData(g.ARRAY_BUFFER,new Float32Array([-1,-1,3,-1,-1,3]),g.STATIC_DRAW);
        g.vertexAttribPointer(0,2,g.FLOAT,false,0,0);g.enableVertexAttribArray(0);
        g.texParameteri(target,g.TEXTURE_MIN_FILTER,g.NEAREST);
        g.texParameteri(target,g.TEXTURE_MAG_FILTER,g.NEAREST);
        function sample(){
            g.drawArrays(g.TRIANGLES,0,3);
            let data=new Uint8Array(8);g.readPixels(0,0,1,2,g.RGBA,g.UNSIGNED_BYTE,data);
            return data.join();
        }
        g.texStorage2D(target,1,f,4,4);
        var src=new Uint16Array(6);new Uint8Array(src.buffer).set(redBlue,2);
        g.compressedTexSubImage2D(target,0,0,0,4,4,f,src,1,4);
        src.fill(0);checks.push(sample(),g.getError());
        g.compressedTexSubImage2D(target,0,0,0,4,4,f,new Uint8Array(7));
        checks.push(g.getError()===g.INVALID_VALUE,sample());
        g.generateMipmap(target);checks.push(g.getError()===g.INVALID_OPERATION);
        var other=document.createElement('canvas').getContext('webgl2');
        checks.push(other.getParameter(g.COMPRESSED_TEXTURE_FORMATS).length);
        checks.join()
    "#),"true,0,true,true,4,255,0,0,255,0,0,255,255,0,true,255,0,0,255,0,0,255,255,true,0");
    assert_eq!(e.console_eval(r#"
        var layers=g.TEXTURE_2D_ARRAY;
        g.bindTexture(layers,g.createTexture());
        g.texStorage3D(layers,1,f,4,4,2);
        g.bindBuffer(g.PIXEL_UNPACK_BUFFER,g.createBuffer());
        g.bufferData(g.PIXEL_UNPACK_BUFFER,new Uint8Array([0,0,0,248,31,0,0,0,85,85]),g.STATIC_DRAW);
        g.compressedTexSubImage3D(layers,0,0,0,1,4,4,1,f,8,2);
        g.bindBuffer(g.PIXEL_UNPACK_BUFFER,null);
        var checks=[g.getError()];
        g.compressedTexSubImage3D(layers,0,0,0,2,4,4,1,f,redBlue);
        checks.push(g.getError()===g.INVALID_VALUE);
        p=g.createProgram();
        shader(g.VERTEX_SHADER,'in vec2 pos;void main(){gl_Position=vec4(pos,0.,1.);}');
        shader(g.FRAGMENT_SHADER,'precision highp float;uniform highp sampler2DArray tex;out vec4 c;void main(){c=texelFetch(tex,ivec3(0,0,int(gl_FragCoord.y)),0);}');
        g.linkProgram(p);g.useProgram(p);
        checks.push(sample(),g.getError());
        Object.freeze(other);
        checks.push(!!other.getExtension('EXT_texture_compression_rgtc'));
        checks.join()
    "#),"0,true,0,0,0,255,255,0,0,255,0,true");
}

#[test]
fn webgl2_samples_uploaded_texture_and_rejects_feedback() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=2 height=2></canvas>",
        "browser_webgl2_sample.html",
    );
    assert_eq!(e.console_eval(r#"
        var g=document.querySelector('canvas').getContext('webgl2'),p=g.createProgram();
        function add(stage,src) {
            const shader=g.createShader(stage);
            g.shaderSource(shader,'#version 300 es\n'+src);
            g.compileShader(shader);
            if (!g.getShaderParameter(shader,g.COMPILE_STATUS)) throw Error(g.getShaderInfoLog(shader));
            g.attachShader(p,shader);
        }
        add(g.VERTEX_SHADER,'in vec2 pos;out vec2 uv;void main(){gl_Position=vec4(pos,0.0,1.0);uv=pos*0.5+0.5;}');
        add(g.FRAGMENT_SHADER,'precision highp float;in vec2 uv;uniform sampler2D image;out vec4 result;void main(){result=texture(image,uv);}');
        g.linkProgram(p);g.useProgram(p);
        g.bindBuffer(g.ARRAY_BUFFER,g.createBuffer());
        g.bufferData(g.ARRAY_BUFFER,new Float32Array([-1,-1,3,-1,-1,3]),g.STATIC_DRAW);
        g.vertexAttribPointer(0,2,g.FLOAT,false,0,0);g.enableVertexAttribArray(0);
        var tex=g.createTexture();
        g.activeTexture(g.TEXTURE1);g.bindTexture(g.TEXTURE_2D,tex);
        g.uniform1i(g.getUniformLocation(p,'image'),1);
        g.texParameteri(g.TEXTURE_2D,g.TEXTURE_MAG_FILTER,g.NEAREST);
        g.texParameteri(g.TEXTURE_2D,g.TEXTURE_MIN_FILTER,g.NEAREST);
        var src=document.createElement('canvas');src.width=2;src.height=2;
        var ctx=src.getContext('2d');ctx.fillStyle='#ff0000';ctx.fillRect(0,0,2,1);
        ctx.fillStyle='#0000ff';ctx.fillRect(0,1,2,1);
        g.pixelStorei(g.UNPACK_FLIP_Y_WEBGL,true);
        g.texImage2D(g.TEXTURE_2D,0,g.RGBA8,g.RGBA,g.UNSIGNED_BYTE,src);
        g.activeTexture(g.TEXTURE0);
        g.drawArrays(g.TRIANGLES,0,3);
        var out=new Uint8Array(8);g.readPixels(0,0,1,2,g.RGBA,g.UNSIGNED_BYTE,out);
        [out.join(),g.getError()].join()
    "#),"0,0,255,255,255,0,0,255,0");
    assert_eq!(e.console_eval(r#"
        var sampler=g.createSampler();
        g.samplerParameterf(sampler,g.TEXTURE_MIN_LOD,-1.5);
        g.bindSampler(1,sampler);
        g.drawArrays(g.TRIANGLES,0,3);
        g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,out);
        var incomplete=out.slice(0,4).join();
        g.samplerParameteri(sampler,g.TEXTURE_MIN_FILTER,g.NEAREST);
        g.samplerParameteri(sampler,g.TEXTURE_MAG_FILTER,g.NEAREST);
        g.drawArrays(g.TRIANGLES,0,3);
        g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,out);
        var lod=g.getSamplerParameter(sampler,g.TEXTURE_MIN_LOD);
        g.deleteSampler(sampler);
        g.activeTexture(g.TEXTURE1);
        [incomplete,out.slice(0,4).join(),lod,g.isSampler(sampler),g.getParameter(g.SAMPLER_BINDING)===null,g.getError()].join()
    "#),"0,0,0,255,0,0,255,255,-1.5,false,true,0");
    assert_eq!(
        e.console_eval(
            r#"
        g.clearColor(0,1,0,1);g.clear(g.COLOR_BUFFER_BIT);
        g.enable(g.BLEND);g.blendColor(0,0,0,0.25);
        g.blendFunc(g.CONSTANT_ALPHA,g.ONE_MINUS_CONSTANT_ALPHA);
        g.drawArrays(g.TRIANGLES,0,3);
        out.fill(19);g.readPixels(-1,0,2,1,g.RGBA,g.UNSIGNED_BYTE,out);
        [g.isEnabled(g.BLEND),out.join(),g.getError()].join()
    "#
        ),
        "true,19,19,19,19,0,191,64,255,0"
    );
    assert_eq!(
        e.console_eval(
            r#"
        g.bindFramebuffer(g.FRAMEBUFFER,g.createFramebuffer());
        g.framebufferTexture2D(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0,g.TEXTURE_2D,tex,0);
        g.drawArrays(g.TRIANGLES,0,3);g.getError()===g.INVALID_OPERATION
    "#
        ),
        "true"
    );
    assert_eq!(
        e.console_eval(
            r#"
        var levels=g.createTexture();
        g.bindTexture(g.TEXTURE_2D,levels);
        g.texStorage2D(g.TEXTURE_2D,2,g.RGBA8,2,2);
        g.framebufferTexture2D(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0,g.TEXTURE_2D,levels,1);
        g.texParameteri(g.TEXTURE_2D,g.TEXTURE_MIN_FILTER,g.NEAREST);
        g.drawArrays(g.TRIANGLES,0,3);
        var baseOnly=g.getError();
        g.texParameteri(g.TEXTURE_2D,g.TEXTURE_MIN_FILTER,g.NEAREST_MIPMAP_NEAREST);
        g.drawArrays(g.TRIANGLES,0,3);
        [baseOnly,g.getError()===g.INVALID_OPERATION].join()
    "#
        ),
        "0,true"
    );
}

#[test]
fn webgl2_texture_layer_upload_and_copy() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=1 height=1></canvas>",
        "browser_webgl2_layers.html",
    );
    assert_eq!(
        e.console_eval(
            r#"
        var g=document.querySelector("canvas").getContext("webgl2"),f=g.createFramebuffer();
        var volume=g.createTexture(),layers=g.createTexture();
        g.bindTexture(g.TEXTURE_3D,volume);
        g.bindTexture(g.TEXTURE_2D_ARRAY,layers);
        g.texStorage3D(g.TEXTURE_2D_ARRAY,2,g.RGBA8,2,2,2);
        var data=new Uint8Array(24);
        data.set([1,2,3,255],8);data.set([4,5,6,255],16);
        g.pixelStorei(g.UNPACK_SKIP_IMAGES,1);
        g.pixelStorei(g.UNPACK_IMAGE_HEIGHT,2);
        g.texImage3D(g.TEXTURE_3D,0,g.RGBA8,1,1,2,0,g.RGBA,g.UNSIGNED_BYTE,data);
        g.bindFramebuffer(g.FRAMEBUFFER,f);
        function read(tex,level,layer){
            g.framebufferTextureLayer(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0,tex,level,layer);
            const out=new Uint8Array(4);
            g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,out);
            return out.join();
        }
        var a=read(volume,0,0),b=read(volume,0,1);
        g.copyTexSubImage3D(g.TEXTURE_2D_ARRAY,1,0,0,1,0,0,1,1);
        [a,b,read(layers,1,0),read(layers,1,1),g.getError()].join()
    "#
        ),
        "1,2,3,255,4,5,6,255,0,0,0,0,4,5,6,255,0"
    );
    assert_eq!(
        e.console_eval(
            r#"
        read(layers,0,1);
        g.clearColor(1,0,0,1);
        g.clear(g.COLOR_BUFFER_BIT);
        [read(layers,0,0),read(layers,0,1),read(layers,1,1),g.getError()].join()
    "#
        ),
        "0,0,0,0,255,0,0,255,4,5,6,255,0"
    );
    assert_eq!(e.console_eval(r#"
        g.bindTexture(g.TEXTURE_2D,volume);
        var mismatch=g.getError()===g.INVALID_OPERATION;
        g.framebufferTextureLayer(g.FRAMEBUFFER,g.COLOR_ATTACHMENT1,layers,1,1);
        var duplicate=g.checkFramebufferStatus(g.FRAMEBUFFER)===g.FRAMEBUFFER_UNSUPPORTED;
        g.framebufferTextureLayer(g.FRAMEBUFFER,g.COLOR_ATTACHMENT1,layers,1,0);
        [mismatch,duplicate,g.checkFramebufferStatus(g.FRAMEBUFFER)===g.FRAMEBUFFER_COMPLETE,g.getError()].join()
    "#),"true,true,true,0");
}

#[test]
fn webgl2_multisample_resolve_and_deferred_program_deletion() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=1 height=1></canvas>",
        "browser_webgl2_resolve.html",
    );
    assert_eq!(e.console_eval(r#"
        var g=document.querySelector("canvas").getContext("webgl2",{antialias:false}), p=g.createProgram();
        function stage(type,src) {
            const shader=g.createShader(type);
            g.shaderSource(shader,'#version 300 es\n'+src);
            g.compileShader(shader);g.attachShader(p,shader);g.deleteShader(shader);
            return shader;
        }
        var vs=stage(g.VERTEX_SHADER,"in vec2 xy;void main(){gl_Position=vec4(xy,0.0,1.0);}");
        var fs=stage(g.FRAGMENT_SHADER,"precision highp float;out vec4 color;void main(){color=vec4(1.0,0.0,0.0,1.0);}");
        g.linkProgram(p);g.useProgram(p);g.deleteProgram(p);
        var held=[g.isShader(vs),g.isProgram(p),g.getShaderParameter(fs,g.DELETE_STATUS),g.getProgramParameter(p,g.DELETE_STATUS),g.getAttachedShaders(p).length];
        g.bindBuffer(g.ARRAY_BUFFER,g.createBuffer());
        g.bufferData(g.ARRAY_BUFFER,new Float32Array([-1,-1,1,-1,-1,1]),g.STATIC_DRAW);
        g.vertexAttribPointer(0,2,g.FLOAT,false,0,0);g.enableVertexAttribArray(0);
        var f=g.createFramebuffer(),rb=g.createRenderbuffer();
        g.bindFramebuffer(g.FRAMEBUFFER,f);g.bindRenderbuffer(g.RENDERBUFFER,rb);
        g.renderbufferStorageMultisample(g.RENDERBUFFER,4,g.RGBA8,1,1);
        g.framebufferRenderbuffer(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0,g.RENDERBUFFER,rb);
        g.drawArrays(g.TRIANGLES,0,3);
        var samples=g.getParameter(g.SAMPLES),out=new Uint8Array(4);
        g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,out);
        var invalid=g.getError()===g.INVALID_OPERATION;
        g.bindFramebuffer(g.DRAW_FRAMEBUFFER,null);
        g.blitFramebuffer(0,0,1,1,0,0,1,1,g.COLOR_BUFFER_BIT,g.NEAREST);
        g.bindFramebuffer(g.READ_FRAMEBUFFER,null);
        g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,out);
        g.useProgram(null);
        [held.join(),samples,invalid,out.join(),g.isProgram(p),g.isShader(vs),g.getError()].join()
    "#),"true,true,true,true,2,4,true,128,0,0,128,false,false,0");
}

#[test]
fn webgl2_level_storage_copy_and_quantization() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=2 height=2></canvas>",
        "browser_webgl2_levels.html",
    );
    assert_eq!(e.console_eval(r#"
        var g=document.querySelector("canvas").getContext("webgl2"), tex=g.createTexture();
        g.bindTexture(g.TEXTURE_2D,tex);
        g.texStorage2D(g.TEXTURE_2D,2,g.RGBA8,2,2);
        g.clearColor(0,1,0,1);g.clear(g.COLOR_BUFFER_BIT);
        g.copyTexSubImage2D(g.TEXTURE_2D,0,0,0,0,0,1,2);
        g.generateMipmap(g.TEXTURE_2D);
        var f=g.createFramebuffer();
        g.bindFramebuffer(g.FRAMEBUFFER,f);
        g.framebufferTexture2D(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0,g.TEXTURE_2D,tex,1);
        function pixel(){
            const v=new Uint8Array(4);g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,v);
            return v.join();
        }
        [g.getTexParameter(g.TEXTURE_2D,g.TEXTURE_IMMUTABLE_LEVELS),
         g.getFramebufferAttachmentParameter(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0,g.FRAMEBUFFER_ATTACHMENT_TEXTURE_LEVEL),
         pixel(),g.getError()].join()
    "#),"2,1,0,128,0,128,0");
    assert_eq!(
        e.console_eval(
            r#"
        var rb=g.createRenderbuffer();g.bindRenderbuffer(g.RENDERBUFFER,rb);
        g.renderbufferStorage(g.RENDERBUFFER,g.RGBA4,1,1);
        g.framebufferRenderbuffer(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0,g.RENDERBUFFER,rb);
        g.clearColor(0.5,0.25,0,1);g.clear(g.COLOR_BUFFER_BIT);
        [g.getParameter(g.RED_BITS),pixel(),g.getError()].join()
    "#
        ),
        "4,136,68,0,255,0"
    );
}

#[test]
fn webgl2_shared_depth_stencil_and_masked_clears() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=2 height=2></canvas>",
        "browser_webgl2_depth.html",
    );
    assert_eq!(e.console_eval(r#"
        var g=document.querySelector("canvas").getContext("webgl2"), p=g.createProgram();
        function stage(type,src) {
            const shader=g.createShader(type);
            g.shaderSource(shader,'#version 300 es\n'+src);
            g.compileShader(shader);
            if(!g.getShaderParameter(shader,g.COMPILE_STATUS))throw Error(g.getShaderInfoLog(shader));
            g.attachShader(p,shader);
        }
        stage(g.VERTEX_SHADER,"in vec4 pos;void main(){gl_Position=pos;}");
        stage(g.FRAGMENT_SHADER,"precision highp float;uniform vec4 tint;out vec4 result;void main(){result=tint;}");
        g.linkProgram(p);g.useProgram(p);
        var tint=g.getUniformLocation(p,"tint");
        g.bindBuffer(g.ARRAY_BUFFER,g.createBuffer());
        g.vertexAttribPointer(0,3,g.FLOAT,false,0,0);g.enableVertexAttribArray(0);
        function draw(z,r,b) {
            g.bufferData(g.ARRAY_BUFFER,new Float32Array([-1,-1,z,3,-1,z,-1,3,z]),g.STATIC_DRAW);
            g.uniform4f(tint,r,0,b,1);
            g.drawArrays(g.TRIANGLES,0,3);
        }
        function pixel(x) {
            const v=new Uint8Array(4);
            g.readPixels(x,0,1,1,g.RGBA,g.UNSIGNED_BYTE,v);
            return v.join();
        }
        function renderbuffer(format) {
            const rb=g.createRenderbuffer();
            g.bindRenderbuffer(g.RENDERBUFFER,rb);
            g.renderbufferStorage(g.RENDERBUFFER,format,2,2);
            return rb;
        }
        var ds=renderbuffer(g.DEPTH24_STENCIL8);
        function frame() {
            const f=g.createFramebuffer();
            g.bindFramebuffer(g.FRAMEBUFFER,f);
            g.framebufferRenderbuffer(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0,g.RENDERBUFFER,renderbuffer(g.RGBA8));
            g.framebufferRenderbuffer(g.FRAMEBUFFER,g.DEPTH_STENCIL_ATTACHMENT,g.RENDERBUFFER,ds);
            if(g.checkFramebufferStatus(g.FRAMEBUFFER)!==g.FRAMEBUFFER_COMPLETE)throw Error("incomplete");
            return f;
        }
        var a=frame(),b=frame();
        g.clearBufferfi(g.DEPTH_STENCIL,0,1,0xa0);
        g.enable(g.DEPTH_TEST);g.enable(g.STENCIL_TEST);
        g.stencilMask(15);g.stencilFunc(g.ALWAYS,7,255);
        g.stencilOp(g.KEEP,g.KEEP,g.REPLACE);
        draw(0,1,0);
        g.bindFramebuffer(g.FRAMEBUFFER,a);
        g.stencilFunc(g.EQUAL,0xa7,255);g.stencilOp(g.KEEP,g.INCR,g.KEEP);
        draw(0.5,1,0);
        var rejected=pixel(0);
        g.stencilFunc(g.EQUAL,0xa8,255);
        draw(-0.5,0,1);
        [g.getParameter(g.DEPTH_BITS),g.getParameter(g.STENCIL_BITS),rejected,pixel(0),g.getError()].join()
    "#),"24,8,0,0,0,0,0,0,255,255,0");
    assert_eq!(
        e.console_eval(
            r#"
        g.enable(g.SCISSOR_TEST);g.scissor(0,0,1,2);
        g.clearStencil(3);g.clear(g.STENCIL_BUFFER_BIT);
        g.disable(g.SCISSOR_TEST);
        g.stencilFunc(g.EQUAL,0xa3,255);
        g.depthFunc(g.GREATER);draw(0.5,1,0);
        [pixel(0),pixel(1),g.getError()].join()
    "#
        ),
        "255,0,0,255,0,0,255,255,0"
    );
    assert_eq!(e.console_eval(r#"
        g.framebufferRenderbuffer(g.FRAMEBUFFER,g.STENCIL_ATTACHMENT,g.RENDERBUFFER,null);
        const combined=g.getFramebufferAttachmentParameter(g.FRAMEBUFFER,g.DEPTH_STENCIL_ATTACHMENT,g.FRAMEBUFFER_ATTACHMENT_OBJECT_NAME);
        [combined===null,g.getError()===g.INVALID_OPERATION,g.getParameter(g.STENCIL_BITS),g.getParameter(g.DEPTH_BITS)].join()
    "#),"true,true,0,24");
}

#[test]
fn webgl2_framebuffer_selectors_and_srgb() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=2 height=2></canvas>",
        "browser_webgl2_srgb.html",
    );
    assert_eq!(
        e.console_eval(
            r#"
        var g=document.querySelector("canvas").getContext("webgl2"),f=g.createFramebuffer();
        g.bindFramebuffer(g.FRAMEBUFFER,f);
        function attach(index,fmt) {
            const r=g.createRenderbuffer();
            g.bindRenderbuffer(g.RENDERBUFFER,r);
            g.renderbufferStorage(g.RENDERBUFFER,fmt,2,2);
            g.framebufferRenderbuffer(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0+index,g.RENDERBUFFER,r);
            return r;
        }
        var linear=attach(0,g.RGBA8), encoded=attach(1,g.SRGB8_ALPHA8);
        function pixel() {
            const bytes=new Uint8Array(4);
            g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,bytes);
            return bytes.join();
        }
        if (g.getRenderbufferParameter(g.RENDERBUFFER,g.RENDERBUFFER_WIDTH)!==2 ||
            g.getFramebufferAttachmentParameter(g.FRAMEBUFFER,g.COLOR_ATTACHMENT1,g.FRAMEBUFFER_ATTACHMENT_OBJECT_NAME)!==encoded ||
            g.getFramebufferAttachmentParameter(g.FRAMEBUFFER,g.COLOR_ATTACHMENT1,g.FRAMEBUFFER_ATTACHMENT_COLOR_ENCODING)!==g.SRGB)
            throw Error("incorrect attachment metadata");
        g.invalidateFramebuffer(g.FRAMEBUFFER,[g.COLOR_ATTACHMENT0]);
        if (g.getError()!==g.NO_ERROR) throw Error("invalidation failed");
        g.invalidateSubFramebuffer(g.FRAMEBUFFER,[g.COLOR_ATTACHMENT0],0,0,-1,1);
        if (g.getError()!==g.INVALID_VALUE) throw Error("negative invalidation width");
        g.drawBuffers([g.NONE,g.COLOR_ATTACHMENT1]);
        g.clearColor(0.5,0,1,1);g.clear(g.COLOR_BUFFER_BIT);
        var before=pixel();
        g.readBuffer(g.COLOR_ATTACHMENT1);
        [before,pixel(),g.getError()].join()
    "#
        ),
        "0,0,0,0,188,0,255,255,0"
    );
    assert_eq!(
        e.console_eval(
            r#"
        g.drawBuffers([g.COLOR_ATTACHMENT0]);
        g.blitFramebuffer(0,0,2,2,0,0,2,2,g.COLOR_BUFFER_BIT,g.NEAREST);
        g.readBuffer(g.COLOR_ATTACHMENT0);
        [pixel(),g.getError()].join()
    "#
        ),
        "128,0,255,255,0"
    );
    assert_eq!(e.console_eval(r#"
        g.readBuffer(g.NONE);pixel();
        var bad=g.getError()===g.INVALID_OPERATION;
        g.bindFramebuffer(g.READ_FRAMEBUFFER,null);
        [bad,g.getParameter(g.READ_BUFFER)===g.BACK,g.getParameter(g.DRAW_FRAMEBUFFER_BINDING)===f,g.getError()].join()
    "#),"true,true,true,0");
    assert_eq!(
        e.console_eval(
            r#"
        g.bindFramebuffer(g.FRAMEBUFFER,null);
        g.deleteRenderbuffer(linear);
        g.bindFramebuffer(g.FRAMEBUFFER,f);
        g.deleteRenderbuffer(linear);
        g.readBuffer(g.COLOR_ATTACHMENT0);
        [g.getParameter(g.DEPTH_BITS),pixel(),g.getError()].join()
    "#
        ),
        "0,128,0,255,255,0"
    );
}

#[test]
fn webgl2_integer_transfers_preserve_words_offsets_and_clear_class() {
    let html = r#"<canvas width=2 height=1></canvas><script>
      var g=document.querySelector('canvas').getContext('webgl2');
      var t=g.createTexture(),f=g.createFramebuffer(),target=g.TEXTURE_2D;
      g.bindTexture(target,t);
      g.texImage2D(target,0,g.RGBA32UI,2,1,0,g.RGBA_INTEGER,g.UNSIGNED_INT,
        new Uint32Array([123,4294967295,16777217,3,4, 5,6,7,8]),1);
      g.bindFramebuffer(g.FRAMEBUFFER,f);
      g.framebufferTexture2D(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0,target,t,0);
      function pixel(){
        const data=new Uint32Array(9);
        g.readPixels(0,0,2,1,g.RGBA_INTEGER,g.UNSIGNED_INT,data,1);
        return data.join();
      }
    </script>"#;
    let (mut e, _) = canvas_render_px(html, "browser_webgl2_integer.html");
    assert_eq!(
        e.console_eval(
            r#"
        var narrow=new Uint32Array(4);
        g.readPixels(0,0,1,1,g.RGBA_INTEGER,g.UNSIGNED_INT,narrow,5);
        var pastEnd=g.getError()===g.INVALID_VALUE;
        g.readPixels(0,0,1,1,g.RGBA_INTEGER,g.UNSIGNED_INT,narrow,4);
        [pastEnd,g.getError()===g.INVALID_OPERATION,narrow.join()].join()
    "#
        ),
        "true,true,0,0,0,0"
    );
    assert_eq!(
        e.console_eval("[pixel(),g.getError()].join()"),
        "0,4294967295,16777217,3,4,5,6,7,8,0"
    );
    assert_eq!(
        e.console_eval(
            r#"
        g.texSubImage2D(target,0,0,0,1,1,g.RGBA_INTEGER,g.UNSIGNED_INT,new Float32Array(4));
        var invalid=g.getError()===g.INVALID_OPERATION;
        g.clear(g.COLOR_BUFFER_BIT);
        [invalid,g.getError()===g.INVALID_OPERATION,pixel()].join()
    "#
        ),
        "true,true,0,4294967295,16777217,3,4,5,6,7,8"
    );
    assert_eq!(
        e.console_eval(
            r#"
        g.colorMask(true,false,true,false);
        g.clearBufferuiv(g.COLOR,0,new Uint32Array([1,2,4294967294,4]));
        [pixel(),g.getError()].join()
    "#
        ),
        "0,1,16777217,4294967294,4,1,6,4294967294,8,0"
    );
    assert_eq!(e.console_eval(r#"
      var p=g.createProgram();
      function stage(type,body){
        const s=g.createShader(type);
        g.shaderSource(s,'#version 300 es\n'+body);g.compileShader(s);g.attachShader(p,s);
      }
      stage(g.VERTEX_SHADER,'void main(){gl_Position=vec4(-0.5,0.0,0.0,1.0);}');
      stage(g.FRAGMENT_SHADER,'precision highp float;uniform highp uvec4 v;layout(location=0) out highp uvec4 c;void main(){c=v+uvec4(1u,2u,3u,4u);}');
      g.linkProgram(p);g.useProgram(p);
      g.uniform4ui(g.getUniformLocation(p,'v'),4294967295,16777217,4294967290,0);
      g.colorMask(true,true,true,true);
      g.drawArrays(g.POINTS,0,1);
      [pixel(),g.getError()].join()
    "#),"0,0,16777219,4294967293,4,1,6,4294967294,8,0");
    assert_eq!(
        e.console_eval(
            r#"
      var copy=g.createFramebuffer(),rb=g.createRenderbuffer();
      g.bindFramebuffer(g.DRAW_FRAMEBUFFER,copy);
      g.bindRenderbuffer(g.RENDERBUFFER,rb);
      g.renderbufferStorage(g.RENDERBUFFER,g.RGBA32UI,2,1);
      g.framebufferRenderbuffer(g.DRAW_FRAMEBUFFER,g.COLOR_ATTACHMENT0,g.RENDERBUFFER,rb);
      g.blitFramebuffer(0,0,2,1,0,0,2,1,g.COLOR_BUFFER_BIT,g.LINEAR);
      var rejected=g.getError()===g.INVALID_OPERATION;
      g.blitFramebuffer(0,0,2,1,2,0,0,1,g.COLOR_BUFFER_BIT,g.NEAREST);
      g.bindFramebuffer(g.READ_FRAMEBUFFER,copy);
      var result=pixel();
      g.bindFramebuffer(g.FRAMEBUFFER,f);
      [rejected,result,g.getError()].join()
    "#
        ),
        "true,0,1,6,4294967294,8,0,16777219,4294967293,4,0"
    );
    assert_eq!(
        e.console_eval(
            r#"
        var layered=g.createTexture();
        g.bindTexture(g.TEXTURE_2D_ARRAY,layered);
        g.texStorage3D(g.TEXTURE_2D_ARRAY,1,g.RG16I,1,1,2);
        g.texSubImage3D(g.TEXTURE_2D_ARRAY,0,0,0,1,1,1,1,g.RG_INTEGER,g.SHORT,
          new Int16Array([100,-32768,32767]),1);
        g.framebufferTextureLayer(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0,layered,0,1);
        var out=new Int32Array(4);
        g.readPixels(0,0,1,1,g.RGBA_INTEGER,g.INT,out);
        [out.join(),g.getError()].join()
    "#
        ),
        "-32768,32767,0,1,0"
    );
}

#[test]
fn webgl2_multiple_fragment_outputs_share_stencil_updates() {
    let html = r#"<canvas width=1 height=1></canvas><script>
      var g=document.querySelector('canvas').getContext('webgl2'),p=g.createProgram();
      function stage(type,body){
        const s=g.createShader(type);
        g.shaderSource(s,'#version 300 es\n'+body);
        g.compileShader(s);g.attachShader(p,s);
      }
      stage(g.VERTEX_SHADER,'void main(){gl_Position=vec4(0.0,0.0,0.0,1.0);}');
      stage(g.FRAGMENT_SHADER,'precision highp float; uniform vec4 colors[2];out vec4 results[2];void main(){results[1]=colors[0];results[0]=colors[1];}');
      g.linkProgram(p);g.useProgram(p);
      g.bindFramebuffer(g.FRAMEBUFFER,g.createFramebuffer());
      function attach(slot,format){
        g.bindRenderbuffer(g.RENDERBUFFER,g.createRenderbuffer());
        g.renderbufferStorage(g.RENDERBUFFER,format,1,1);
        g.framebufferRenderbuffer(g.FRAMEBUFFER,slot,g.RENDERBUFFER,g.getParameter(g.RENDERBUFFER_BINDING));
      }
      attach(g.COLOR_ATTACHMENT0,g.RGBA8);
      attach(g.COLOR_ATTACHMENT1,g.RGBA8);
      attach(g.STENCIL_ATTACHMENT,g.STENCIL_INDEX8);
      g.drawBuffers([g.COLOR_ATTACHMENT0,g.COLOR_ATTACHMENT1]);
      g.enable(g.STENCIL_TEST);g.stencilFunc(g.EQUAL,0,255);g.stencilOp(g.KEEP,g.KEEP,g.INCR);
      var loc=g.getUniformLocation(p,'colors');
      g.uniform4fv(loc,[1,0,0,1,0,1,0,1]);
      g.drawArrays(g.POINTS,0,1);
      function read(slot){
        g.readBuffer(slot);
        const rgba=new Uint8Array(4);
        g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,rgba);
        return rgba.join();
      }
      </script>"#;
    let (mut e, _) = canvas_render_px(html, "browser_webgl2_multiple_outputs.html");
    assert_eq!(e.console_eval("[g.getFragDataLocation(p,'results[1]'),read(g.COLOR_ATTACHMENT0),read(g.COLOR_ATTACHMENT1),g.getError()].join()"),"1,0,255,0,255,255,0,0,255,0");
    assert_eq!(
        e.console_eval(
            r#"
      g.stencilFunc(g.EQUAL,1,255);
      g.uniform4fv(loc,[0,0,1,1,1,1,0,1]);g.drawArrays(g.POINTS,0,1);
      [read(g.COLOR_ATTACHMENT0),read(g.COLOR_ATTACHMENT1),g.getError()].join()
    "#
        ),
        "255,255,0,255,0,0,255,255,0"
    );
}

#[test]
fn webgl2_view_offsets_use_unsigned_long_long_and_lengths_use_gluint() {
    let html = r#"<canvas></canvas><script>
      var g=document.querySelector('canvas').getContext('webgl2'),checks=[];
      const t=g.ARRAY_BUFFER, data=new Uint8Array([1,2,3,4]), dest=new Uint8Array(4);
      const big=2**32;
      function expect(err){checks.push(g.getError()===err)}
      g.bindBuffer(t,g.createBuffer());
      g.bufferData(t,data,g.STATIC_DRAW);
      g.getBufferSubData(t,0,dest,big);
      expect(g.INVALID_VALUE);
      checks.push(dest.join()==='0,0,0,0');
      g.bufferSubData(t,0,dest,big);
      expect(g.INVALID_VALUE);
      g.bufferData(t,dest,g.STATIC_DRAW,big);
      expect(g.INVALID_VALUE);
      g.getBufferSubData(t,0,dest,2**64,2**32+4);
      expect(0);
      checks.push(dest.join()==='1,2,3,4');
      g.clearBufferfv(g.COLOR,0,[1,1,1,1],big);
      expect(g.INVALID_VALUE);
      g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,dest,big);
      expect(g.INVALID_VALUE);
      g.bindTexture(g.TEXTURE_2D,g.createTexture());
      g.texImage2D(g.TEXTURE_2D,0,g.RGBA8,1,1,0,g.RGBA,g.UNSIGNED_BYTE,data,big);
      expect(g.INVALID_OPERATION);
      g.bindTexture(g.TEXTURE_3D,g.createTexture());
      g.texImage3D(g.TEXTURE_3D,0,g.RGBA8,1,1,1,0,g.RGBA,g.UNSIGNED_BYTE,data,big);
      expect(g.INVALID_OPERATION);
      const p=g.createProgram();
      function attach(type,body){
        const s=g.createShader(type);
        g.shaderSource(s,'#version 300 es\n'+body);
        g.compileShader(s);
        g.attachShader(p,s);
      }
      attach(g.VERTEX_SHADER,'uniform vec4 u;void main(){gl_Position=u;}');
      attach(g.FRAGMENT_SHADER,'precision highp float;out vec4 c;void main(){c=vec4(1.);}');
      g.linkProgram(p);
      g.useProgram(p);
      const loc=g.getUniformLocation(p,'u');
      g.uniform4fv(loc,[1,2,3,4],big);
      expect(g.INVALID_VALUE);
      g.uniform4fv(loc,[1,2,3,4],2**64);
      expect(0);
      checks.push(g.getUniform(p,loc).join()==='1,2,3,4');
      </script>"#;
    let (mut e, _) = canvas_render_px(html, "browser_webgl2_view_offsets.html");
    assert_eq!(
        e.console_eval("checks.join()"),
        "true,true,true,true,true,true,true,true,true,true,true,true,true"
    );
}

#[test]
fn webgl2_feedback_query_and_fence_collection_preserves_paused_capture() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=1 height=1></canvas>",
        "browser_webgl2_feedback_collection.html",
    );
    assert_eq!(e.console_eval(r#"
        var g=document.querySelector('canvas').getContext('webgl2',{antialias:false});
        var t=g.TRANSFORM_FEEDBACK_BUFFER,f=g.TRANSFORM_FEEDBACK,q=g.ANY_SAMPLES_PASSED;
        var p=g.createProgram();
        function add(stage,body){
            var s=g.createShader(stage);
            g.shaderSource(s,'#version 300 es\nprecision highp float;'+body);
            g.compileShader(s);
            g.attachShader(p,s);
        }
        add(g.VERTEX_SHADER,'out float x;void main(){x=float(gl_VertexID+7);gl_Position=vec4(0.,0.,0.,1.);gl_PointSize=1.;}');
        add(g.FRAGMENT_SHADER,'out vec4 c;void main(){c=vec4(1.);}');
        g.transformFeedbackVaryings(p,['x'],g.INTERLEAVED_ATTRIBS);
        g.linkProgram(p);
        g.useProgram(p);
        var saved=g.createTransformFeedback(),b=g.createBuffer();
        g.bindTransformFeedback(f,saved);
        g.bindBufferRange(t,0,b,4,8);
        g.bufferData(t,16,g.DYNAMIC_READ);
        g.beginTransformFeedback(g.POINTS);
        g.drawArrays(g.POINTS,0,1);
        g.pauseTransformFeedback();
        function pin(){
            var tf=g.createTransformFeedback(),qr=g.createQuery();
            tf.tag=42;
            qr.tag=67;
            g.bindTransformFeedback(f,tf);
            g.beginQuery(q,qr);
        }
        pin();
        var fence=g.fenceSync(g.SYNC_GPU_COMMANDS_COMPLETE,0);
        function cycle(){
            var tf=g.createTransformFeedback(),qr=g.createQuery(),s=g.fenceSync(g.SYNC_GPU_COMMANDS_COMPLETE,0);
            return tf&&qr&&s&&!g.isTransformFeedback(tf)&&!g.isQuery(qr)&&g.isSync(s);
        }
        var n=0;
        while(n<1100&&cycle())n++;
        var current=g.getParameter(g.TRANSFORM_FEEDBACK_BINDING).tag;
        var active=g.getQuery(q,g.CURRENT_QUERY).tag;
        g.endQuery(q);
        g.bindTransformFeedback(f,saved);
        var paused=g.getParameter(g.TRANSFORM_FEEDBACK_PAUSED);
        g.resumeTransformFeedback();
        g.drawArrays(g.POINTS,1,1);
        g.endTransformFeedback();
        var data=new Float32Array(4);
        g.getBufferSubData(t,0,data);
        [n,current,active,paused,data.join(),g.getSyncParameter(fence,g.SYNC_STATUS)===g.UNSIGNALED,g.getError()].join()
    "#),"1100,42,67,true,0,7,8,0,true,0");
    e.tick();
    assert_eq!(
        e.console_eval("g.getSyncParameter(fence,g.SYNC_STATUS)===g.SIGNALED"),
        "true"
    );
}

#[test]
fn webgl2_uniform_buffer_resize_releases_unused_feedback_storage() {
    let (mut e, _) = canvas_render_px("<canvas></canvas>", "browser_webgl2_feedback_storage.html");
    assert_eq!(
        e.console_eval(
            r#"
        var g=document.querySelector('canvas').getContext('webgl2');
        var t=g.TRANSFORM_FEEDBACK_BUFFER,f=g.TRANSFORM_FEEDBACK,u=g.UNIFORM_BUFFER;
        g.bindBufferBase(u,1,g.createBuffer());
        function setup(){
            var tf=g.createTransformFeedback(),b=g.createBuffer();
            g.bindTransformFeedback(f,tf);
            g.bindBufferRange(t,0,b,12,32);
            g.bufferData(t,10<<20,g.STATIC_DRAW);
            g.bindTransformFeedback(f,null);
            g.deleteBuffer(b);
            return tf;
        }
        var saved=setup();
        g.bufferData(u,10<<20,g.DYNAMIC_DRAW);
        var full=g.getError()===g.OUT_OF_MEMORY;
        g.bindTransformFeedback(f,saved);
        var start=g.getIndexedParameter(g.TRANSFORM_FEEDBACK_BUFFER_START,0);
        g.bindTransformFeedback(f,null);
        saved=null;
        g.bufferData(u,10<<20,g.DYNAMIC_DRAW);
        [full,start,g.getBufferParameter(u,g.BUFFER_SIZE),g.getError()].join()
    "#
        ),
        "true,12,10485760,0"
    );
}

#[test]
fn webgl2_large_views_transfer_only_the_requested_window() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=1 height=1></canvas>",
        "browser_webgl2_large_views.html",
    );
    assert_eq!(e.console_eval(r#"
        var g=document.querySelector('canvas').getContext('webgl2');
        var u=g.ARRAY_BUFFER,t=g.TEXTURE_2D_ARRAY,size=34<<20,heap=new ArrayBuffer(size+16);
        var pixels=new Uint8Array(heap,8,size),shorts=new Uint16Array(heap,8,size/2);
        var n=size-4;
        for(var key of ['byteOffset','byteLength','buffer','length']){
            Object.defineProperty(shorts,key,{value:0});
        }
        pixels.set([1,2,3,4],n);
        g.bindBuffer(u,g.createBuffer());
        g.bufferData(u,shorts,g.STATIC_DRAW,n/2,2);
        pixels.fill(0,n);
        g.getBufferSubData(u,0,shorts,n/2,2);
        var first=pixels.subarray(n).join();
        g.bufferSubData(u,0,shorts,size/2,1);
        var rejected=g.getError()===g.INVALID_VALUE;
        g.bindTexture(t,g.createTexture());
        g.texImage3D(t,0,g.RGBA8,1,1,1,0,g.RGBA,g.UNSIGNED_BYTE,pixels,n);
        g.bindFramebuffer(g.FRAMEBUFFER,g.createFramebuffer());
        g.framebufferTextureLayer(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0,g.getParameter(g.TEXTURE_BINDING_2D_ARRAY),0,0);
        pixels.fill(17,n-1);
        g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,pixels,n);
        [first,rejected,pixels.subarray(n-1).join(),new Uint8Array(heap)[size+8],g.getError()].join()
    "#),"1,2,3,4,true,17,1,2,3,4,0,0");
}

#[test]
fn webgl2_buffer_readback_validates_the_source_and_all_feedback_sessions() {
    let html = r#"<canvas></canvas><script>
      var g=document.querySelector('canvas').getContext('webgl2'),p=g.createProgram();
      function attach(type,body){
        const s=g.createShader(type);
        g.shaderSource(s,'#version 300 es\n'+body);
        g.compileShader(s);
        g.attachShader(p,s);
      }
      attach(g.VERTEX_SHADER,'out float x;void main(){x=1.;gl_Position=vec4(0.);}');
      attach(g.FRAGMENT_SHADER,'precision highp float;out vec4 c;void main(){c=vec4(1.);}');
      g.transformFeedbackVaryings(p,['x'],g.INTERLEAVED_ATTRIBS);
      g.linkProgram(p);
      g.useProgram(p);
      const t=g.TRANSFORM_FEEDBACK_BUFFER, f=g.TRANSFORM_FEEDBACK;
      const tf=g.createTransformFeedback(), other=g.createBuffer();
      g.bindTransformFeedback(f,tf);
      g.bindBufferBase(t,0,g.createBuffer());
      g.bufferData(t,16,g.DYNAMIC_READ);
      g.bindBuffer(t,other);
      g.bufferData(t,new Uint8Array([7,8]),g.STATIC_READ);
      g.bindBuffer(g.COPY_READ_BUFFER,other);
      var checks=[];
      function read(target,expected,offset=0,start=0,count=0){
        const bytes=new Uint8Array([1,2]);
        g.getBufferSubData(target,offset,bytes,start,count);
        const err=g.getError();
        checks.push(err===expected && bytes.join()===(expected===0?'7,8':'1,2'));
      }
      read(t,0);
      read(t,g.INVALID_VALUE,-1);
      read(t,g.INVALID_VALUE,0,1,2);
      read(t,g.INVALID_OPERATION,1);
      read(t,g.INVALID_OPERATION,2,1,1);
      g.beginTransformFeedback(g.POINTS);
      read(t,g.INVALID_OPERATION);
      read(g.COPY_READ_BUFFER,0);
      g.pauseTransformFeedback();
      read(t,g.INVALID_OPERATION);
      g.bindTransformFeedback(f,null);
      read(t,g.INVALID_OPERATION);
      read(g.COPY_READ_BUFFER,0);
      g.bindTransformFeedback(f,tf);
      g.endTransformFeedback();
      read(t,0);
      </script>"#;
    let (mut e, _) = canvas_render_px(html, "browser_webgl2_readback_errors.html");
    assert_eq!(
        e.console_eval("checks.join()"),
        "true,true,true,true,true,true,true,true,true,true,true"
    );
}

#[test]
fn webgl2_feedback_capture_pause_capacity_and_query() {
    let html = r#"<canvas></canvas><script>
      var g=document.querySelector('canvas').getContext('webgl2'),p=g.createProgram();
      function attach(type,body){
        const s=g.createShader(type);
        g.shaderSource(s,'#version 300 es\n'+body);
        g.compileShader(s);
        g.attachShader(p,s);
      }
      attach(g.VERTEX_SHADER,'out float x; out vec2 y; void main(){x=float(gl_VertexID);y=vec2(2.0,3.0);}');
      attach(g.FRAGMENT_SHADER,'precision highp float;out vec4 c;void main(){c=vec4(1.0);}');
      g.transformFeedbackVaryings(p,['y','x'],g.INTERLEAVED_ATTRIBS);
      g.linkProgram(p);
      g.useProgram(p);
      var feedback=g.createTransformFeedback(),buffer=g.createBuffer(),q=g.createQuery();
      var target=g.TRANSFORM_FEEDBACK_BUFFER,query=g.TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN;
      g.bindTransformFeedback(g.TRANSFORM_FEEDBACK,feedback);
      g.bindBuffer(target,buffer);
      g.bufferData(target,32,g.DYNAMIC_READ);
      g.bindBufferRange(target,0,buffer,4,24);
      g.enable(g.RASTERIZER_DISCARD);
      g.beginQuery(query,q);
      g.beginTransformFeedback(g.POINTS);
      g.drawArrays(g.POINTS,1,1);
      g.pauseTransformFeedback();
      g.drawArrays(g.POINTS,2,1);
      g.resumeTransformFeedback();
      g.drawArrays(g.POINTS,3,1);
      </script>"#;
    let (mut e, _) = canvas_render_px(html, "browser_webgl2_feedback.html");
    assert_eq!(e.console_eval("[g.getTransformFeedbackVarying(p,0).name,g.getParameter(g.TRANSFORM_FEEDBACK_ACTIVE),g.getError()].join()"),"y,true,0");
    assert_eq!(
        e.console_eval(
            r#"
      g.pauseTransformFeedback();
      g.bindTransformFeedback(g.TRANSFORM_FEEDBACK,null);
      g.linkProgram(p);
      var relink=g.getError()===g.INVALID_OPERATION;
      g.bufferData(target,8,g.STATIC_DRAW);
      var replace=g.getError()===g.INVALID_OPERATION;
      g.bindTransformFeedback(g.TRANSFORM_FEEDBACK,feedback);
      g.resumeTransformFeedback();
      [relink,replace,g.getBufferParameter(target,g.BUFFER_SIZE),g.getError()].join()
    "#
        ),
        "true,true,32,0"
    );
    assert_eq!(
        e.console_eval("g.drawArrays(g.POINTS,0,1);g.getError()===g.INVALID_OPERATION"),
        "true"
    );
    assert_eq!(e.console_eval("g.endTransformFeedback();g.endQuery(query);g.getQueryParameter(q,g.QUERY_RESULT)===null"),"true");
    e.tick();
    assert_eq!(
        e.console_eval(
            r#"
      var data=new Float32Array(8);
      g.getBufferSubData(target,0,data);
      [data.join(),g.getQueryParameter(q,g.QUERY_RESULT),g.getError()].join()
    "#
        ),
        "0,2,3,1,2,3,3,0,2,0"
    );
}

#[test]
fn webgl2_generic_attribute_types_and_buffer_usage() {
    let (mut e, _) = canvas_render_px("<canvas></canvas>", "browser_webgl2_generic.html");
    assert_eq!(
        e.console_eval(
            r#"
        var g=document.querySelector('canvas').getContext('webgl2');
        function current(){return g.getVertexAttrib(3,g.CURRENT_VERTEX_ATTRIB)}
        g.vertexAttribI4ui(3,4294967295,2,3,4);
        g.bindVertexArray(g.createVertexArray());
        [current() instanceof Uint32Array,current().join(),g.getError()].join()
    "#
        ),
        "true,4294967295,2,3,4,0"
    );
    assert_eq!(e.console_eval("g.vertexAttribI4iv(3,new Int32Array([-2,3,4,5]));[current() instanceof Int32Array,current().join()].join()"),"true,-2,3,4,5");
    assert_eq!(e.console_eval("g.vertexAttrib2f(3,0.5,1);g.vertexAttrib3fv(3,[1]);[current() instanceof Float32Array,current().join(),g.getError()===g.INVALID_VALUE].join()"),"true,0.5,1,0,1,true");
    assert_eq!(
        e.console_eval(
            r#"
        g.bindBuffer(g.ARRAY_BUFFER,g.createBuffer());
        g.bufferData(g.ARRAY_BUFFER,64,g.STREAM_READ);
        var precision=g.getShaderPrecisionFormat(g.VERTEX_SHADER,g.HIGH_FLOAT);
        [g.getBufferParameter(g.ARRAY_BUFFER,g.BUFFER_SIZE),
         g.getBufferParameter(g.ARRAY_BUFFER,g.BUFFER_USAGE)===g.STREAM_READ,
         precision.precision,g.getError()].join()
    "#
        ),
        "64,true,23,0"
    );
    assert_eq!(
        e.console_eval(
            r#"
        g.hint(g.FRAGMENT_SHADER_DERIVATIVE_HINT,g.NICEST);
        g.lineWidth(2);
        g.polygonOffset(3,-1);
        g.sampleCoverage(0.25,true);
        g.enable(g.SAMPLE_COVERAGE);
        [g.getParameter(g.FRAGMENT_SHADER_DERIVATIVE_HINT)===g.NICEST,
         g.getParameter(g.LINE_WIDTH),g.getParameter(g.ALIASED_LINE_WIDTH_RANGE).join(),
         g.getParameter(g.POLYGON_OFFSET_FACTOR),g.getParameter(g.POLYGON_OFFSET_UNITS),
         g.isEnabled(g.SAMPLE_COVERAGE),g.getParameter(g.SAMPLE_COVERAGE_VALUE),
         g.getParameter(g.SAMPLE_COVERAGE_INVERT),g.getError()].join()
    "#
        ),
        "true,2,1,1,3,-1,true,0.25,true,0"
    );
    assert_eq!(e.console_eval(r#"
        g.lineWidth(0);
        var badWidth=g.getError()===g.INVALID_VALUE;
        g.compressedTexImage2D(g.TEXTURE_2D,0,g.RGBA,1,1,0,new Uint8Array(4));
        [badWidth,g.getParameter(g.COMPRESSED_TEXTURE_FORMATS).length,g.getError()===g.INVALID_ENUM].join()
    "#),"true,0,true");
}

#[test]
fn webgl2_prototype_and_buffer_ranges() {
    let (mut e, _) = canvas_render_px("<canvas></canvas>", "browser_webgl2_ranges.html");
    assert_eq!(e.console_eval(r#"
        var gl=document.querySelector('canvas').getContext('webgl2');
        var api=WebGL2RenderingContext.prototype;
        function badReceiver(){try{api.createVertexArray.call({})}catch(e){return e instanceof TypeError}}
        var a=api.createVertexArray.call(gl);
        gl.bindVertexArray(a);
        [badReceiver(),gl.isVertexArray(a),gl.createVertexArray===api.createVertexArray].join()
    "#),"true,true,true");
    assert_eq!(
        e.console_eval(
            r#"
        var methods={};
        for (const name in gl) {
          if (typeof gl[name]==="function") methods[name]=gl[name].bind(gl);
        }
        methods.clearColor(1,0,0,1);
        [typeof methods.texStorage3D,methods.getParameter(gl.COLOR_CLEAR_VALUE).join(),
         gl.hasOwnProperty('clearColor'),methods.getError()].join()
    "#
        ),
        "function,1,0,0,1,false,0"
    );
    assert_eq!(
        e.console_eval(
            r#"
        var initial=gl.isEnabled(gl.DITHER);
        gl.disable(gl.DITHER);
        var disabled=gl.getParameter(gl.DITHER);
        gl.enable(gl.DITHER);
        [initial,disabled,gl.isEnabled(gl.DITHER),gl.getError()].join()
    "#
        ),
        "true,false,true,0"
    );
    assert_eq!(
        e.console_eval(
            r#"
        var src=gl.createBuffer(),dst=gl.createBuffer();
        gl.bindBuffer(gl.COPY_READ_BUFFER,src);
        gl.bufferData(gl.COPY_READ_BUFFER,new Uint16Array([4,5,6,7]),gl.STATIC_DRAW,1,2);
        gl.bindBuffer(gl.COPY_WRITE_BUFFER,dst);
        gl.bufferData(gl.COPY_WRITE_BUFFER,new ArrayBuffer(8),gl.DYNAMIC_DRAW);
        gl.copyBufferSubData(gl.COPY_READ_BUFFER,gl.COPY_WRITE_BUFFER,0,2,4);
        var output=new Uint16Array([9,9,9,9]);
        gl.getBufferSubData(gl.COPY_WRITE_BUFFER,2,output,1,2);
        [output.join(),gl.getError()].join()
    "#
        ),
        "9,5,6,9,0"
    );
    assert_eq!(
        e.console_eval(
            r#"
        gl.copyBufferSubData(gl.COPY_READ_BUFFER,gl.COPY_READ_BUFFER,0,1,2);
        var overlap=gl.getError()===gl.INVALID_VALUE;
        gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER,dst);
        var conflict=gl.getError()===gl.INVALID_OPERATION;
        gl.bindBuffer(gl.UNIFORM_BUFFER,src);
        gl.bindBufferRange(gl.UNIFORM_BUFFER,0,src,3,1);
        [overlap,conflict,gl.getError()===gl.INVALID_VALUE].join()
    "#
        ),
        "true,true,true"
    );
    assert_eq!(
        e.console_eval(
            r#"
        var bytes=new Uint8Array([9,9,9,9,9,9]);
        gl.clearColor(1,0,0,1);gl.clear(gl.COLOR_BUFFER_BIT);
        gl.readPixels(0,0,1,1,gl.RGBA,gl.UNSIGNED_BYTE,bytes,1);
        [bytes.join(),gl.getError()].join()
    "#
        ),
        "9,255,0,0,255,9,0"
    );
}

#[test]
fn webgl2_nonnullable_arguments_and_framebuffer_errors() {
    let (mut e, _) = canvas_render_px("<canvas></canvas>", "browser_webgl2_idl.html");
    assert_eq!(
        e.console_eval(
            r#"
        var gl=document.querySelector('canvas').getContext('webgl2');
        function rejects(f){
            try { f(); } catch(e) {return e instanceof TypeError && gl.getError()===gl.NO_ERROR;}
            return false;
        }
        [rejects(()=>gl.getShaderSource(null)),
         rejects(()=>gl.getProgramInfoLog(null)),
         rejects(()=>gl.beginQuery(gl.ANY_SAMPLES_PASSED,null)),
         rejects(()=>gl.waitSync(null,0,gl.TIMEOUT_IGNORED)),
         rejects(()=>gl.getUniform(gl.createProgram(),null)),
         gl.getParameter(gl.MAX_VIEWPORT_DIMS).join(),
         gl.getParameter(gl.SUBPIXEL_BITS)>=4,gl.getError()].join()
    "#
        ),
        "true,true,true,true,true,4096,4096,true,0"
    );
    assert_eq!(
        e.console_eval(
            r#"
        var program=gl.createProgram();
        var rejected=rejects(()=>gl.attachShader(program,undefined))
            && rejects(()=>gl.bindTexture(gl.TEXTURE_2D,0));
        gl.bindTexture(gl.TEXTURE_2D,undefined);
        var unbound=gl.getError()===gl.NO_ERROR;
        gl.bindAttribLocation(program,0,'webgl_private');
        var reserved=gl.getError()===gl.INVALID_OPERATION;
        gl.bindAttribLocation(program,0,'bad@name');
        [rejected,unbound,reserved,gl.getError()===gl.INVALID_VALUE].join()
    "#
        ),
        "true,true,true,true"
    );
    assert_eq!(e.console_eval(r#"
        gl.drawBuffers([]);
        var first=gl.getError();
        gl.bindFramebuffer(gl.FRAMEBUFFER,gl.createFramebuffer());
        gl.invalidateFramebuffer(gl.FRAMEBUFFER,[gl.COLOR_ATTACHMENT0+gl.getParameter(gl.MAX_COLOR_ATTACHMENTS)]);
        var second=gl.getError();
        gl.bindRenderbuffer(gl.RENDERBUFFER,gl.createRenderbuffer());
        gl.renderbufferStorageMultisample(gl.RENDERBUFFER,5,gl.RGBA8,1,1);
        [first,second,gl.getError()].every(x=>x===gl.INVALID_OPERATION)
    "#),"true");
    assert_eq!(e.console_eval(r#"
        gl.bindTexture(gl.TEXTURE_CUBE_MAP,gl.createTexture());
        function face(i) {
            gl.texImage2D(gl.TEXTURE_CUBE_MAP_POSITIVE_X+i,0,gl.RGBA8,2,2,0,gl.RGBA,gl.UNSIGNED_BYTE,null);
        }
        face(0);
        gl.framebufferTexture2D(gl.FRAMEBUFFER,gl.COLOR_ATTACHMENT0,gl.TEXTURE_CUBE_MAP_POSITIVE_X,gl.getParameter(gl.TEXTURE_BINDING_CUBE_MAP),0);
        var missing=gl.checkFramebufferStatus(gl.FRAMEBUFFER)===gl.FRAMEBUFFER_INCOMPLETE_ATTACHMENT;
        for(let i=1;i<6;i++)face(i);
        [missing,gl.checkFramebufferStatus(gl.FRAMEBUFFER)===gl.FRAMEBUFFER_COMPLETE,gl.getError()].join()
    "#),"true,true,0");
}

#[test]
fn webgl2_unreferenced_programs_release_sources_and_retire_locations() {
    let (mut e, _) = canvas_render_px("<canvas></canvas>", "browser_webgl2_lifetime.html");
    assert_eq!(e.console_eval(r#"
        var g=document.querySelector("canvas").getContext("webgl2");
        function program() {
            const p=g.createProgram();
            function stage(type,code) {
                const s=g.createShader(type);
                g.shaderSource(s,'#version 300 es\n'+code);
                g.compileShader(s);
                g.attachShader(p,s);
            }
            stage(g.VERTEX_SHADER,"void main(){gl_Position=vec4(0.);}");
            stage(g.FRAGMENT_SHADER,"precision highp float;uniform float u;out vec4 c;void main(){c=vec4(u);}");
            g.linkProgram(p);
            return p;
        }
        var p=program(),stale=g.getUniformLocation(p,"u");
        g.useProgram(p);
        p=null;
        for(let i=0;i<24;i++) {
            const scratch=g.createShader(g.VERTEX_SHADER);
            g.shaderSource(scratch," ".repeat(50000));
        }
        [g.getAttachedShaders(g.getParameter(g.CURRENT_PROGRAM)).length,g.getError()].join()
    "#),"2,0");
    assert_eq!(e.console_eval(r#"
        g.useProgram(null);
        p=program();
        g.useProgram(p);
        g.uniform1f(stale,1);
        [g.getError()===g.INVALID_OPERATION,g.getUniform(p,g.getUniformLocation(p,"u")),g.getError()].join()
    "#),"true,0,0");
}

#[test]
fn webgl2_uniform_arrays_matrices_and_link_generation() {
    let html = r#"<canvas width="2" height="2"></canvas><script>
      var g=document.querySelector('canvas').getContext('webgl2'), p=g.createProgram();
      function stage(type,body){
        const s=g.createShader(type);
        g.shaderSource(s,'#version 300 es\n'+body);
        g.compileShader(s);
        if(!g.getShaderParameter(s,g.COMPILE_STATUS)) throw Error(g.getShaderInfoLog(s));
        g.attachShader(p,s);
      }
      stage(g.VERTEX_SHADER,'in vec4 pos; uniform mat4 transform;uniform mat2x3 bases[2]; void main(){gl_Position=transform*pos+vec4(bases[0][0]+bases[1][1],0.);}');
      stage(g.FRAGMENT_SHADER,'precision highp float; uniform vec4[2] palette; uniform float factor; out vec4 color; void main(){color=palette[1]*factor;}');
      g.linkProgram(p);
      g.useProgram(p);
      function loc(name){return g.getUniformLocation(p,name);}
      var m=loc('transform'), f=loc('factor'), colors=loc('palette');
      g.uniformMatrix4fv(m,false,new Float32Array([1,0,0,0, 0,1,0,0, 0,0,1,0, 1,0,0,1]));
      g.uniform4fv(colors,new Float32Array([8,1,0,0,1,0,1,0,1,8]),1,8);
      g.uniform1f(f,0.5);
      g.bindBuffer(g.ARRAY_BUFFER,g.createBuffer());
      g.bufferData(g.ARRAY_BUFFER,new Float32Array([-1.5,-0.5]),g.STATIC_DRAW);
      g.vertexAttribPointer(0,2,g.FLOAT,false,0,0);
      g.enableVertexAttribArray(0);
      g.drawArrays(g.POINTS,0,1);
      var pixel=new Uint8Array(4);
      g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,pixel);
      </script>"#;
    let (mut e, _) = canvas_render_px(html, "browser_webgl2_matrix.html");
    assert_eq!(
        e.console_eval(
            r#"
        var typeError=false;
        try {g.getAttachedShaders(null)} catch(error){typeError=error instanceof TypeError}
        [typeError,g.getAttachedShaders(p).length,g.getError(),
         g.getActiveUniformBlockName(p,-1)===null,g.getError()===g.INVALID_VALUE].join()
    "#
        ),
        "true,2,0,true,true"
    );
    assert_eq!(
        e.console_eval("[g.getProgramParameter(p,g.LINK_STATUS),pixel.join(),g.getError()].join()"),
        "true,0,128,0,128,0"
    );
    assert_eq!(
        e.console_eval(
            r#"
        var threw=false;
        try {g.uniform1fv(f, 1)} catch(e) {threw=e instanceof TypeError}
        for (let j=0;j<1100;j++) loc('factor');
        [threw,loc('factor')!==f,g.getUniform(p,f),g.getError(),
         g.getBufferParameter(g.ARRAY_BUFFER,0)===null,g.getError()===g.INVALID_ENUM].join()
    "#
        ),
        "true,true,0.5,0,true,true"
    );
    assert_eq!(e.console_eval(r#"
        g.uniformMatrix2x3fv(loc('bases'),true,new Float32Array([99,1,2,3,4,5,6,7,8,9,10,11,12,99]),1,12);
        [g.getUniform(p,loc('bases')).join(),g.getUniform(p,loc('bases[1]')).join(),g.getError()].join()
    "#),"1,3,5,2,4,6,7,9,11,8,10,12,0");
    assert_eq!(e.console_eval("[g.getUniform(p,m)[12],g.getUniform(p,loc('palette[1]')).join(),loc('palette[2]')===null,g.getFragDataLocation(p,'color')].join()"),"1,0,1,0,1,true,0");
    assert_eq!(e.console_eval("var idx=g.getUniformIndices(p,['palette'])[0],info=g.getActiveUniform(p,idx);[info.name,info.size,info.type===g.FLOAT_VEC4,g.getActiveAttrib(p,0).name,g.getActiveUniforms(p,[idx],g.UNIFORM_BLOCK_INDEX)[0]].join()"),"palette[0],2,true,pos,-1");
    assert_eq!(
        e.console_eval(
            "g.uniform1i(f,2);[g.getError()===g.INVALID_OPERATION,g.getUniform(p,f)].join()"
        ),
        "true,0.5"
    );
    assert_eq!(e.console_eval("g.linkProgram(p);g.uniform1f(f,1);[g.getError()===g.INVALID_OPERATION,g.getUniform(p,loc('factor'))].join()"),"true,0");
}

#[test]
fn webgl2_feedback_component_limits_are_checked_at_link_time() {
    let html = r#"<canvas></canvas><script>
        var g=document.querySelector("canvas").getContext("webgl2");
        function makeProgram(n) {
            const p=g.createProgram();
            function stage(type,source){
                const shader=g.createShader(type);
                g.shaderSource(shader,'#version 300 es\n'+source);
                g.compileShader(shader);
                if(!g.getShaderParameter(shader,g.COMPILE_STATUS))throw Error(g.getShaderInfoLog(shader));
                g.attachShader(p,shader);
            }
            stage(g.VERTEX_SHADER,'out vec4 data['+n+'];out float extra;void main(){gl_Position=vec4(0.);extra=3.;for(int i=0;i<'+n+';++i)data[i]=vec4(float(i));}');
            stage(g.FRAGMENT_SHADER,'precision highp float;out vec4 c;void main(){c=vec4(1.);}');
            return p;
        }
        var sep=g.SEPARATE_ATTRIBS, inter=g.INTERLEAVED_ATTRIBS;
        var limit=g.getParameter(g.MAX_TRANSFORM_FEEDBACK_SEPARATE_COMPONENTS);
        var p=makeProgram(limit/4), large=makeProgram(limit/4+1);
        function link(program,mode,names){
            g.transformFeedbackVaryings(program,names,mode);
            const error=g.getError();
            g.linkProgram(program);
            return [error,g.getProgramParameter(program,g.LINK_STATUS),g.getError()].join();
        }
    </script>"#;
    let (mut e, _) = canvas_render_px(html, "browser_webgl2_feedback_limit.html");
    assert_eq!(
        e.console_eval(
            "[limit,g.getParameter(g.MAX_TRANSFORM_FEEDBACK_INTERLEAVED_COMPONENTS)].join()"
        ),
        "64,64"
    );
    assert_eq!(e.console_eval("link(p,sep,['data','extra'])"), "0,true,0");
    assert_eq!(
        e.console_eval("link(p,inter,['data','extra'])"),
        "0,false,0"
    );
    assert_eq!(e.console_eval("link(large,sep,['data'])"), "0,false,0");
    assert_eq!(e.console_eval("link(large,sep,['data[16]'])"), "0,true,0");
    assert_eq!(e.console_eval("link(p,inter,['data'])"), "0,true,0");
    // A pending selection does not change the executable before relink.
    assert_eq!(e.console_eval(r#"
        g.transformFeedbackVaryings(p,Array(limit+1).fill('extra'),inter);
        [g.getError(),g.getProgramParameter(p,g.LINK_STATUS),g.getTransformFeedbackVarying(p,0).size].join()
    "#),"0,true,16");
    assert_eq!(
        e.console_eval(
            "g.linkProgram(p);[g.getProgramParameter(p,g.LINK_STATUS),g.getError()].join()"
        ),
        "false,0"
    );
    assert_eq!(e.console_eval("link(p,sep,['data'])"), "0,true,0");
    // Too many separate bindings fails immediately and preserves the selection.
    assert_eq!(e.console_eval(r#"
        g.transformFeedbackVaryings(p,Array(g.getParameter(g.MAX_TRANSFORM_FEEDBACK_SEPARATE_ATTRIBS)+1).fill('extra'),sep);
        const rejected=g.getError()===g.INVALID_VALUE;
        g.linkProgram(p);
        [rejected,g.getProgramParameter(p,g.LINK_STATUS),g.getTransformFeedbackVarying(p,0).size,g.getError()].join()
    "#),"true,true,16,0");
}

#[test]
fn webgl2_feedback_captures_seven_matrices_from_separate_vertex_buffers() {
    let html = r#"<canvas></canvas><script>
      var g=document.querySelector('canvas').getContext('webgl2'), p=g.createProgram();
      function stage(type,src) {
        const shader=g.createShader(type);
        g.shaderSource(shader,'#version 300 es\n'+src);
        g.compileShader(shader);
        if(!g.getShaderParameter(shader,g.COMPILE_STATUS))throw Error(g.getShaderInfoLog(shader));
        g.attachShader(p,shader);
      }
      let declarations='in vec4 pos;flat out mat3 a[3];flat out mat3 b[4];';
      let body='gl_Position=pos;';
      for(let i=0;i<7;i++){
        declarations+='in mat3 m'+i+';';
        body+=(i<3?'a['+i:'b['+(i-3))+']=m'+i+';';
      }
      stage(g.VERTEX_SHADER,declarations+'void main(){'+body+'}');
      stage(g.FRAGMENT_SHADER,'precision highp float;out vec4 c;void main(){c=vec4(1.);}');
      g.transformFeedbackVaryings(p,['a[1]','b[0]','b[3]'],g.SEPARATE_ATTRIBS);
      g.linkProgram(p);
      g.useProgram(p);
      const pos=g.getAttribLocation(p,'pos');
      g.bindBuffer(g.ARRAY_BUFFER,g.createBuffer());
      g.bufferData(g.ARRAY_BUFFER,new Float32Array([0,0,0,1]),g.STATIC_DRAW);
      g.vertexAttribPointer(pos,4,g.FLOAT,false,268,0);
      var overLimit=g.getError()===g.INVALID_VALUE;
      g.vertexAttribPointer(pos,4,g.FLOAT,false,0,0);
      g.enableVertexAttribArray(pos);
      for(let i=0;i<7;i++){
        const slot=g.getAttribLocation(p,'m'+i);
        g.bindBuffer(g.ARRAY_BUFFER,g.createBuffer());
        g.bufferData(g.ARRAY_BUFFER,Float32Array.from({length:9},(_,j)=>i*10+j),g.STATIC_DRAW);
        for(let j=0;j<3;j++){
          g.vertexAttribPointer(slot+j,3,g.FLOAT,false,36,j*12);
          g.enableVertexAttribArray(slot+j);
        }
      }
      const target=g.TRANSFORM_FEEDBACK_BUFFER, outputs=[];
      for(let i=0;i<3;i++){
        outputs.push(g.createBuffer());
        g.bindBuffer(target,outputs[i]);g.bufferData(target,36,g.DYNAMIC_READ);
        g.bindBufferBase(target,i,outputs[i]);
      }
      g.enable(g.RASTERIZER_DISCARD);
      g.beginTransformFeedback(g.POINTS);
      g.drawArrays(g.POINTS,0,1);
      g.endTransformFeedback();
      var captured=outputs.map(b=>{
        const values=new Float32Array(9);
        g.bindBuffer(target,b);
        g.getBufferSubData(target,0,values);
        return values.join();
      });
    </script>"#;
    let (mut e, _) = canvas_render_px(html, "browser_webgl2_separate_matrix_inputs.html");
    assert_eq!(
        e.console_eval("[overLimit,captured.join(),g.getError()].join()"),
        "true,10,11,12,13,14,15,16,17,18,30,31,32,33,34,35,36,37,38,60,61,62,63,64,65,66,67,68,0"
    );
}

#[test]
fn webgl2_matrix_feedback_reflects_arrays_and_writes_columns() {
    let html = r#"<canvas></canvas><script>
      var g=document.querySelector('canvas').getContext('webgl2'), p=g.createProgram();
      function stage(type,src) {
        const shader=g.createShader(type);
        g.shaderSource(shader,'#version 300 es\n'+src);
        g.compileShader(shader);
        g.attachShader(p,shader);
      }
      stage(g.VERTEX_SHADER,'flat out mat2 data[2];void main(){gl_Position=vec4(1.);'+
         'data[0][0]=vec2(1.,2.);data[0][1]=vec2(3.,4.);data[1]=mat2(5.,6.,7.,8.);}');
      stage(g.FRAGMENT_SHADER,'precision highp float;out vec4 c;void main(){c=vec4(1.);}');
      g.transformFeedbackVaryings(p,['data'],g.SEPARATE_ATTRIBS);
      g.linkProgram(p);
      g.useProgram(p);
      var info=g.getTransformFeedbackVarying(p,0);
      var target=g.TRANSFORM_FEEDBACK_BUFFER,b=g.createBuffer(),values=new Float32Array(8);
      g.bindBuffer(target,b);
      g.bufferData(target,32,g.DYNAMIC_READ);
      g.bindBufferBase(target,0,b);
      g.enable(g.RASTERIZER_DISCARD);
      g.beginTransformFeedback(g.POINTS);
      g.drawArrays(g.POINTS,0,1);
      g.endTransformFeedback();
      g.getBufferSubData(target,0,values);
    </script>"#;
    let (mut e, _) = canvas_render_px(html, "browser_webgl2_matrix_feedback.html");
    assert_eq!(
        e.console_eval(
            "[info.name,info.size,info.type===g.FLOAT_MAT2,values.join(),g.getError()].join()"
        ),
        "data,2,true,1,2,3,4,5,6,7,8,0"
    );
    assert_eq!(
        e.console_eval(
            r#"
        const saved=g.createTransformFeedback();
        g.bindTransformFeedback(g.TRANSFORM_FEEDBACK,saved);
        g.bindBufferBase(target,0,b);
        g.bindTransformFeedback(g.TRANSFORM_FEEDBACK,null);
        g.deleteBuffer(b);
        const detached=g.getIndexedParameter(g.TRANSFORM_FEEDBACK_BUFFER_BINDING,0)===null;
        g.createBuffer();
        g.bindTransformFeedback(g.TRANSFORM_FEEDBACK,saved);
        g.beginTransformFeedback(g.POINTS);
        g.drawArrays(g.POINTS,0,1);
        g.endTransformFeedback();
        [detached,g.isBuffer(b),g.getError()].join()
    "#
        ),
        "true,false,0"
    );
    assert_eq!(e.console_eval("g.transformFeedbackVaryings(p,['data','data[0]'],g.SEPARATE_ATTRIBS);g.linkProgram(p);g.getProgramParameter(p,g.LINK_STATUS)"),"false");
}

#[test]
fn webgl2_points_use_vertex_size_and_upper_left_fragment_coordinates() {
    let html = r#"<canvas width="4" height="4"></canvas><script>
      var g=document.querySelector('canvas').getContext('webgl2',{antialias:false});
      var p=g.createProgram();
      function stage(type,src) {
        const s=g.createShader(type);
        g.shaderSource(s,'#version 300 es\n'+src);
        g.compileShader(s);
        g.attachShader(p,s);
      }
      stage(g.VERTEX_SHADER,'uniform float diameter;void main(){gl_Position=vec4(0.,0.,0.,1.); gl_PointSize=diameter;}');
      stage(g.FRAGMENT_SHADER,'precision highp float;out vec4 c;void main(){c=vec4(gl_PointCoord,0.,1.);}');
      g.transformFeedbackVaryings(p,['gl_PointSize'],g.SEPARATE_ATTRIBS);
      g.linkProgram(p);
      g.useProgram(p);
      g.uniform1f(g.getUniformLocation(p,'diameter'),2);
      g.drawArrays(g.POINTS,0,1);
      function pixel(x,y) {
        const data=new Uint8Array(4);
        g.readPixels(x,y,1,1,g.RGBA,g.UNSIGNED_BYTE,data);
        return data.join();
      }
      var result=[g.getParameter(g.ALIASED_POINT_SIZE_RANGE)[1]>=2,
        g.getTransformFeedbackVarying(p,0).type===g.FLOAT,
        pixel(0,0),pixel(1,1),pixel(2,2),g.getError()].join();
    </script>"#;
    let (mut e, _) = canvas_render_px(html, "browser_webgl2_point_coord.html");
    assert_eq!(
        e.console_eval("result"),
        "true,true,0,0,0,0,64,191,0,255,191,64,0,255,0"
    );
}

#[test]
fn webgl2_float_attachments_preserve_out_of_range_values_and_masks() {
    let (mut e, _) = canvas_render_px("<canvas></canvas>", "browser_webgl2_float_framebuffer.html");
    assert_eq!(e.console_eval(r#"
        var g=document.querySelector('canvas').getContext('webgl2',{antialias:false});
        var t=g.TEXTURE_2D,f=g.FRAMEBUFFER,attachment=g.COLOR_ATTACHMENT0;
        var fb=g.createFramebuffer(),src=g.createTexture(), dst=g.createTexture(), out=[];
        g.bindFramebuffer(f,fb);
        function attach(tex){g.framebufferTexture2D(f,attachment,t,tex,0);}
        function read() {
            let p=new Float32Array(4);
            g.readPixels(0,0,1,1,g.RGBA,g.FLOAT,p);
            out.push(p.join(),g.getError());
        }
        g.bindTexture(t,src);g.texStorage2D(t,1,g.RGBA32F,1,1);attach(src);
        out.push(g.checkFramebufferStatus(f)===g.FRAMEBUFFER_INCOMPLETE_ATTACHMENT);
        let ext=g.getExtension('EXT_color_buffer_float');
        out.push(!!ext,ext===g.getExtension('ext_COLOR_buffer_FLOAT'),g.checkFramebufferStatus(f)===g.FRAMEBUFFER_COMPLETE);
        out.push(g.getFramebufferAttachmentParameter(f,attachment,g.FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE)===g.FLOAT);
        g.clearColor(-2,3.5,0.25,4);g.clear(g.COLOR_BUFFER_BIT);read();
        g.bindTexture(t,dst);g.copyTexImage2D(t,0,g.RGBA32F,0,0,1,1,0);attach(dst);
        g.colorMask(false,false,true,false);
        g.clearBufferfv(g.COLOR,0,new Float32Array([0,0,-8,1]));read();
        g.colorMask(true,true,true,true);
        g.bindFramebuffer(f,null);
        g.drawingBufferStorage(g.RGBA16F,1,1);
        g.clearColor(-3,9.75,0.25,1);g.clear(g.COLOR_BUFFER_BIT);read();
        g.drawingBufferStorage(g.RGBA8,1,1);
        var bytes=new Uint8Array(4);g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,bytes);
        out.push(bytes.join(),g.getError());
        out.join()
    "#),"true,true,true,true,true,-2,3.5,0.25,4,0,-2,3.5,-8,4,0,-3,9.75,0.25,1,0,0,0,0,0,0");
}

#[test]
fn webgl2_packed_copies_and_volume_mipmaps_preserve_linear_precision() {
    let (mut e, _) = canvas_render_px("<canvas></canvas>", "browser_webgl2_packed_copy_mips.html");
    assert_eq!(e.console_eval(r#"
        var g=document.querySelector("canvas").getContext("webgl2"), t=g.TEXTURE_2D, v=g.TEXTURE_3D,
            f=g.FRAMEBUFFER, a=g.COLOR_ATTACHMENT0, packed=g.UNSIGNED_INT_2_10_10_10_REV;
        var src=g.createTexture(), dst=g.createTexture(), volume=g.createTexture(), out=[];
        g.bindFramebuffer(f,g.createFramebuffer());
        g.bindTexture(t,src);
        g.texStorage2D(t,2,g.RGB10_A2,2,2);
        function attach(tex,level){g.framebufferTexture2D(f,a,t,tex,level)}
        function read() {
            var p=new Uint32Array(1);
            g.readPixels(0,0,1,1,g.RGBA,packed,p);
            out.push(p[0]&1023,p[0]>>>10&1023,p[0]>>>20&1023,p[0]>>>30,g.getError());
        }
        attach(src,0);
        g.clearColor(1/1023,513/1023,1022/1023,2/3);g.clear(g.COLOR_BUFFER_BIT);
        g.colorMask(false,false,false,false);
        g.bindTexture(t,dst);g.copyTexImage2D(t,0,g.RGB10_A2,0,0,2,2,0);
        attach(dst,0);read();
        g.bindTexture(t,src);g.generateMipmap(t);attach(src,1);read();
        g.bindTexture(v,volume);g.texStorage3D(v,2,g.RGB10_A2,2,2,2);
        attach(src,0);g.copyTexSubImage3D(v,0,0,0,0,0,0,2,2);
        g.copyTexSubImage3D(v,0,0,0,1,0,0,2,2);
        g.generateMipmap(v);
        g.framebufferTextureLayer(f,a,volume,1,0);read();
        var srgb=g.createTexture();g.bindTexture(v,srgb);g.texStorage3D(v,2,g.SRGB8_ALPHA8,1,1,2);
        g.texSubImage3D(v,0,0,0,0,1,1,2,g.RGBA,g.UNSIGNED_BYTE,new Uint8Array([0,0,0,0,255,255,255,255]));
        g.generateMipmap(v);g.framebufferTextureLayer(f,a,srgb,1,0);
        var color=new Uint8Array(4);g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,color);
        out.push(color.join(),g.getError());out.join()
    "#),"1,513,1022,2,0,1,513,1022,2,0,1,513,1022,2,0,188,188,188,128,0");
}

#[test]
fn webgl2_packed_blit_preserves_low_bits_and_ignores_color_mask() {
    let html = r#"<canvas></canvas><script>
      var g=document.querySelector('canvas').getContext('webgl2');
      function target() {
        const f=g.createFramebuffer(), t=g.createTexture();
        g.bindTexture(g.TEXTURE_2D,t);
        g.texStorage2D(g.TEXTURE_2D,1,g.RGB10_A2,1,1);
        g.bindFramebuffer(g.FRAMEBUFFER,f);
        g.framebufferTexture2D(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0,g.TEXTURE_2D,t,0);
        return f;
      }
      var dst=target(), src=target(), pixel=new Uint32Array(1);
      g.clearColor(1/1023, 513/1023, 1022/1023, 2/3);
      g.clear(g.COLOR_BUFFER_BIT);
      g.bindFramebuffer(g.DRAW_FRAMEBUFFER,dst);
      g.colorMask(false,false,false,false);
      g.blitFramebuffer(0,0,1,1,0,0,1,1,g.COLOR_BUFFER_BIT,g.NEAREST);
      g.bindFramebuffer(g.READ_FRAMEBUFFER,dst);
      g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_INT_2_10_10_10_REV,pixel);
    </script>"#;
    let (mut e, _) = canvas_render_px(html, "browser_webgl2_packed_blit.html");
    assert_eq!(
        e.console_eval(
            "var v=pixel[0];[v&1023,(v>>>10)&1023,(v>>>20)&1023,v>>>30,g.getError()].join()"
        ),
        "1,513,1022,2,0"
    );
}

#[test]
fn webgl2_upload_replays_detached_canvas_chain_at_draw_time() {
    let (mut e, _) = canvas_render_px(
        r#"<canvas></canvas><script>
        const g=document.querySelector('canvas').getContext('webgl2');
        function context(width){
            const canvas=document.createElement('canvas');
            canvas.width=width;
            canvas.height=2;
            return canvas.getContext('2d');
        }
        const first=context(3), flipped=context(3), clipped=context(2);
        const image=first.createImageData(3,2);
        for(let i=0;i<6;i++)image.data.set([i+1,0,0,255],4*i);
        first.putImageData(image,0,0);
        flipped.translate(0,2);
        flipped.scale(1,-1);
        flipped.drawImage(first.canvas,3,2,-3,-2);
        first.clearRect(0,0,3,2);
        clipped.drawImage(flipped.canvas,-1,0);
        flipped.canvas.width=1;
        g.bindTexture(g.TEXTURE_2D,g.createTexture());
        g.texImage2D(g.TEXTURE_2D,0,g.RGBA8,g.RGBA,g.UNSIGNED_BYTE,clipped.canvas);
        g.bindFramebuffer(g.FRAMEBUFFER,g.createFramebuffer());
        g.framebufferTexture2D(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0,g.TEXTURE_2D,g.getParameter(g.TEXTURE_BINDING_2D),0);
        const b=new Uint8Array(16);
        g.readPixels(0,0,2,2,g.RGBA,g.UNSIGNED_BYTE,b);
        </script>"#,
        "webgl2-detached-canvas-chain.html",
    );
    assert_eq!(
        e.console_eval("[b[0],b[4],b[8],b[12],g.getError()].join()"),
        "5,6,2,3,0"
    );
}

#[test]
fn webgl2_fullscreen_draw_tracks_texture_changes_and_scissor() {
    let (mut e, _) = canvas_render_px(
        r##"<canvas width="4" height="2"></canvas><script>
        const g=document.querySelector('canvas').getContext('webgl2',{antialias:true});
        const p=g.createProgram();
        for(const [type,src] of [
            [g.VERTEX_SHADER,'in vec2 pos;out vec2 uv;void main(){gl_Position=vec4(pos,0.,1.);uv=pos*0.5+0.5;}'],
            [g.FRAGMENT_SHADER,'precision highp float;in vec2 uv;uniform sampler2D t;out vec4 c;void main(){c=texture(t,uv);}']
        ]){
            const s=g.createShader(type);
            g.shaderSource(s,'#version 300 es\n'+src);
            g.compileShader(s);
            g.attachShader(p,s);
        }
        g.linkProgram(p);
        g.useProgram(p);
        g.bindBuffer(g.ARRAY_BUFFER,g.createBuffer());
        g.bufferData(g.ARRAY_BUFFER,new Float32Array([-1,-1,1,-1,1,1,-1,-1,1,1,-1,1]),g.STATIC_DRAW);
        g.vertexAttribPointer(0,2,g.FLOAT,false,0,0);
        g.enableVertexAttribArray(0);
        g.bindTexture(g.TEXTURE_2D,g.createTexture());
        g.texParameteri(g.TEXTURE_2D,g.TEXTURE_MIN_FILTER,g.NEAREST);
        g.texParameteri(g.TEXTURE_2D,g.TEXTURE_MAG_FILTER,g.NEAREST);
        const results=[];
        function draw(colors){
            g.texImage2D(g.TEXTURE_2D,0,g.RGBA8,colors.length/4,1,0,g.RGBA,g.UNSIGNED_BYTE,new Uint8Array(colors));
            g.drawArrays(g.TRIANGLES,0,6);
            for(const x of [0,3]){
                const b=new Uint8Array(4);
                g.readPixels(x,0,1,1,g.RGBA,g.UNSIGNED_BYTE,b);
                results.push(b[0]);
            }
        }
        draw([25,0,0,255]);
        g.enable(g.SCISSOR_TEST);
        g.scissor(2,0,2,2);
        draw([50,0,0,255]);
        g.disable(g.SCISSOR_TEST);
        draw([75,0,0,255,100,0,0,255]);
        draw([125,0,0,255]);
        </script>"##,
        "webgl2-fullscreen-draw.html",
    );
    assert_eq!(
        e.console_eval("[results.join(),g.getError()].join()"),
        "25,25,25,50,75,100,125,125,0"
    );
}

#[test]
fn webgl2_dense_constant_color_draw_preserves_the_nearest_triangle() {
    let html = r##"<canvas width=192 height=192></canvas><script>
      const g=document.querySelector("canvas").getContext("webgl2",
          {antialias:false,preserveDrawingBuffer:true});
      const p=g.createProgram();
      function stage(type,body){
        const s=g.createShader(type);
        g.shaderSource(s,"#version 300 es\n"+body);
        g.compileShader(s);
        g.attachShader(p,s);
      }
      stage(g.VERTEX_SHADER,"layout(location=0) in vec4 a;void main(){gl_Position=a;}");
      stage(g.FRAGMENT_SHADER,"precision highp float;uniform vec4 u;out vec4 c;void main(){c=u;}");
      g.linkProgram(p);
      g.useProgram(p);
      const color=g.getUniformLocation(p,"u"), positions=[];
      for(let i=0;i<512;i++){
        const z=i===511?-.5:i/1024;
        positions.push(-1,-1,z,1, 1,-1,z,1, 0,1,z,1);
      }
      g.bindBuffer(g.ARRAY_BUFFER,g.createBuffer());
      g.bufferData(g.ARRAY_BUFFER,new Float32Array(positions),g.STATIC_DRAW);
      g.enableVertexAttribArray(0);
      g.vertexAttribPointer(0,4,g.FLOAT,false,0,0);
      g.enable(g.DEPTH_TEST);
      g.uniform4f(color,1,0,0,1);
      g.drawArrays(g.TRIANGLES,0,1536);
      var status=g.getError();
      // A triangle between the first and last depths must be occluded.
      g.bufferSubData(g.ARRAY_BUFFER,0,new Float32Array([-1,-1,-.25,1,1,-1,-.25,1,0,1,-.25,1]));
      g.uniform4f(color,0,1,0,1);
      g.drawArrays(g.TRIANGLES,0,3);
      var pixel=new Uint8Array(4);
      g.readPixels(96,96,1,1,g.RGBA,g.UNSIGNED_BYTE,pixel);
      var after=g.getError();
    </script>"##;
    let (mut e, _) = canvas_render_px(html, "webgl2-dense-depth.html");
    assert_eq!(
        e.console_eval("[status,pixel.join(),after].join()"),
        "0,255,0,0,255,0"
    );
}

#[test]
fn webgl2_fence_after_one_hundred_thousand_triangles() {
    let (mut e, _) = canvas_render_px(
        r#"<canvas width="1" height="1"></canvas>"#,
        "webgl2-large-fence.html",
    );
    assert_eq!(e.console_eval(r##"
        var g=document.querySelector("canvas").getContext("webgl2",{antialias:false,preserveDrawingBuffer:true});
        var p=g.createProgram();
        for (const [stage,source] of [
            [g.VERTEX_SHADER,"layout(location=0) in vec4 a; void main(){gl_Position=a;}"],
            [g.FRAGMENT_SHADER,"precision highp float; out vec4 c; void main(){c=vec4(gl_FragCoord.z,.5,.75,1.);}"]
        ]) {
            const s=g.createShader(stage);
            g.shaderSource(s,"#version 300 es\n"+source);
            g.compileShader(s);
            g.attachShader(p,s);
        }
        g.linkProgram(p);
        g.useProgram(p);
        g.bindBuffer(g.ARRAY_BUFFER,g.createBuffer());
        // Exercise the dense numeric array conversion used by dEQP sync.
        const positions=[];
        for(let i=0;i<99999;i++)positions.push(-1,-1,0,1, 1,-1,0,1, 0,1,0,1);
        // Only the final triangle reaches depth 0.25. The readback
        // catches truncation or dropped vertices between draw batches.
        positions.push(-1,-1,-.5,1, 1,-1,-.5,1, 0,1,-.5,1);
        const vertices=new Float32Array(positions);
        g.bufferData(g.ARRAY_BUFFER,vertices,g.STATIC_DRAW);
        g.enableVertexAttribArray(0);
        g.vertexAttribPointer(0,4,g.FLOAT,false,0,0);
        g.enable(g.DEPTH_TEST);
        g.clear(g.COLOR_BUFFER_BIT|g.DEPTH_BUFFER_BIT);
        g.drawArrays(g.TRIANGLES,0,300000);
        var sync=g.fenceSync(g.SYNC_GPU_COMMANDS_COMPLETE,0);
        g.flush();
        [g.getBufferParameter(g.ARRAY_BUFFER,g.BUFFER_SIZE),g.isSync(sync),
         g.clientWaitSync(sync,g.SYNC_FLUSH_COMMANDS_BIT,0)===g.TIMEOUT_EXPIRED,g.getError()].join()
    "##), "4800000,true,true,0");
    e.tick();
    assert_eq!(
        e.console_eval(
            r#"
        g.waitSync(sync,0,g.TIMEOUT_IGNORED);
        const signaled=g.clientWaitSync(sync,0,0)===g.ALREADY_SIGNALED;
        const pixel=new Uint8Array(4);
        g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,pixel);
        g.deleteSync(sync);
        [signaled,pixel.join(),g.isSync(sync),g.getError()].join()
    "#
        ),
        "true,64,128,191,255,false,0"
    );
}

#[test]
fn webgl2_large_index_stream_preserves_restart_and_instance_ids() {
    let (mut e, _) = canvas_render_px(
        r##"<canvas width="2" height="1"></canvas><script>
        const g=document.querySelector("canvas").getContext("webgl2");
        const p=g.createProgram();
        for (const [type,src] of [
            [g.VERTEX_SHADER,"flat out int id;void main(){id=gl_VertexID;gl_Position=vec4(float(gl_InstanceID)-0.5,0.,0.,1.);gl_PointSize=1.;}"],
            [g.FRAGMENT_SHADER,"precision highp float;flat in int id;out vec4 c;void main(){c=vec4(float(id)/255.,0.,0.,1.);}"]
        ]) {
            const s=g.createShader(type);
            g.shaderSource(s,"#version 300 es\n"+src);
            g.compileShader(s);
            g.attachShader(p,s);
        }
        g.linkProgram(p);
        g.useProgram(p);
        g.bindBuffer(g.ELEMENT_ARRAY_BUFFER,g.createBuffer());
        const elements=new Uint16Array(70000).fill(65535);
        elements[0]=1;elements[65537]=42;
        g.bufferData(g.ELEMENT_ARRAY_BUFFER,elements,g.STATIC_DRAW);
        g.drawElementsInstanced(g.POINTS,elements.length,g.UNSIGNED_SHORT,0,2);
        const pixels=new Uint8Array(8);
        g.readPixels(0,0,2,1,g.RGBA,g.UNSIGNED_BYTE,pixels);
        </script>"##,
        "webgl2-large-element-stream.html",
    );
    assert_eq!(
        e.console_eval("[g.getError(),pixels.join()].join()"),
        "0,42,0,0,255,42,0,0,255"
    );
}

#[test]
fn webgl2_rasterizer_discard_suppresses_clears_but_validates_arguments() {
    let (mut e, _) = canvas_render_px(
        r#"<canvas width="1" height="1"></canvas><script>
        const g=document.querySelector("canvas").getContext("webgl2");
        const pixel=new Uint8Array(4);
        g.clearColor(1,0,0,1);
        g.clear(g.COLOR_BUFFER_BIT);
        g.enable(g.RASTERIZER_DISCARD);
        g.clearColor(0,1,0,1);
        g.clear(g.COLOR_BUFFER_BIT);
        g.clearBufferfv(g.COLOR,0,new Float32Array([0,0,1,1]));
        g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,pixel);
        const result=[pixel.join(),g.getError()];
        g.clearBufferfv(g.COLOR,0,new Float32Array(3));
        result.push(g.getError()===g.INVALID_VALUE);
        g.disable(g.RASTERIZER_DISCARD);
        g.clear(g.COLOR_BUFFER_BIT);
        g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,pixel);
        result.push(pixel.join(),g.getError());
        </script>"#,
        "webgl2-rasterizer-discard-clears.html",
    );
    assert_eq!(
        e.console_eval("result.join()"),
        "255,0,0,255,0,true,0,255,0,255,0"
    );
}

#[test]
fn webgl2_instanced_triangles_cross_batch_boundaries() {
    let (mut e, _) = canvas_render_px(
        r##"<canvas width="2" height="1"></canvas><script>
        const g=document.querySelector("canvas").getContext("webgl2",{antialias:false});
        const p=g.createProgram();
        for (const [type,src] of [
            [g.VERTEX_SHADER,"layout(location=0) in vec2 pos;void main(){gl_Position=vec4(pos.x+float(gl_InstanceID)-0.5,pos.y,0.,1.);}"],
            [g.FRAGMENT_SHADER,"precision highp float;out vec4 c;void main(){c=vec4(0.,1.,0.,1.);}"]
        ]) {
            const s=g.createShader(type);
            g.shaderSource(s,"#version 300 es\n"+src);
            g.compileShader(s);
            g.attachShader(p,s);
        }
        g.linkProgram(p);
        g.useProgram(p);
        const pos=new Float32Array(65538*2);
        pos.set([-.45,-1,.45,-1,0,1],65535*2);
        g.bindBuffer(g.ARRAY_BUFFER,g.createBuffer());
        g.bufferData(g.ARRAY_BUFFER,pos,g.STATIC_DRAW);
        g.vertexAttribPointer(0,2,g.FLOAT,false,0,0);
        g.enableVertexAttribArray(0);
        const pixels=new Uint8Array(16);
        g.drawArraysInstanced(g.TRIANGLES,0,65538,2);
        g.readPixels(0,0,2,1,g.RGBA,g.UNSIGNED_BYTE,pixels,0);
        g.clear(g.COLOR_BUFFER_BIT);
        const indices=new Uint32Array(32772);
        for(let i=0;i<32769;i++)indices[i]=i;
        indices.set([65535,65536,65537],32769);
        g.bindBuffer(g.ELEMENT_ARRAY_BUFFER,g.createBuffer());
        g.bufferData(g.ELEMENT_ARRAY_BUFFER,indices,g.STATIC_DRAW);
        g.drawElementsInstanced(g.TRIANGLES,indices.length,g.UNSIGNED_INT,0,2);
        g.readPixels(0,0,2,1,g.RGBA,g.UNSIGNED_BYTE,pixels,8);
        </script>"##,
        "webgl2-instanced-batches.html",
    );
    assert_eq!(
        e.console_eval("[g.getError(),pixels.join()].join()"),
        "0,0,255,0,255,0,255,0,255,0,255,0,255,0,255,0,255"
    );
}

#[test]
fn webgl2_array_types_route_uniforms_through_varyings_to_two_attachments() {
    let (mut e, _) = canvas_render_px(
        r#"<canvas width="1" height="1"></canvas><script>
        var g=document.querySelector('canvas').getContext('webgl2',{antialias:false});
        var p=g.createProgram();
        function attach(type,source){
            let s=g.createShader(type);
            g.shaderSource(s,'#version 300 es\nprecision highp float;'+source);
            g.compileShader(s);
            if(!g.getShaderParameter(s,g.COMPILE_STATUS)) throw Error(g.getShaderInfoLog(s));
            g.attachShader(p,s);
        }
        attach(g.VERTEX_SHADER,'const int N=2; out vec4[N] v; uniform vec4[1+1] source;'+
            'void main(){v[0]=source[0];v[1]=source[1];gl_Position=vec4(0.,0.,0.,1.);gl_PointSize=1.;}');
        attach(g.FRAGMENT_SHADER,'in vec4 v[2u]; layout(location=0) out vec4[max(1,2)] c;'+
            'void main(){c[0]=v[1];c[1]=v[0];}');
        g.linkProgram(p);
        g.useProgram(p);
        g.uniform4fv(g.getUniformLocation(p,'source'),new Float32Array([1,0,0,1,0,1,0,1]));
        g.bindFramebuffer(g.FRAMEBUFFER,g.createFramebuffer());
        var outs=[g.COLOR_ATTACHMENT0,g.COLOR_ATTACHMENT1];
        for(let a of outs){
            let t=g.createTexture();
            g.bindTexture(g.TEXTURE_2D,t);
            g.texStorage2D(g.TEXTURE_2D,1,g.RGBA8,1,1);
            g.framebufferTexture2D(g.FRAMEBUFFER,a,g.TEXTURE_2D,t,0);
        }
        g.drawBuffers(outs);
        g.drawArrays(g.POINTS,0,1);
        var pixels=new Uint8Array(8);
        for(let i=0;i<2;i++){
            g.readBuffer(outs[i]);
            g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,pixels,i*4);
        }
        </script>"#,
        "webgl2-array-interfaces.html",
    );
    assert_eq!(
        e.console_eval("[g.getFragDataLocation(p,'c[1]'),pixels.join(),g.getError()].join()"),
        "1,0,255,0,255,255,0,0,255,0"
    );
}

#[test]
fn webgl2_empty_draws_validate_state_without_fetching_vertices() {
    let html = r#"<canvas width="1" height="1"></canvas><script>
        const gl = document.querySelector('canvas').getContext('webgl2',{preserveDrawingBuffer:true});
        const p = gl.createProgram();
        function attach(type, src) {
            const s = gl.createShader(type);
            gl.shaderSource(s, '#version 300 es\n' + src);
            gl.compileShader(s);
            if (!gl.getShaderParameter(s, gl.COMPILE_STATUS)) throw Error(gl.getShaderInfoLog(s));
            gl.attachShader(p, s);
        }
        attach(gl.VERTEX_SHADER, 'layout(location=0) in vec2 pos; void main(){gl_Position=vec4(pos,0.,1.);}');
        attach(gl.FRAGMENT_SHADER, 'precision highp float; layout(std140) uniform Paint {vec4 color;}; out vec4 c;void main(){c=color;}');
        gl.linkProgram(p);
        if (!gl.getProgramParameter(p, gl.LINK_STATUS)) throw Error(gl.getProgramInfoLog(p));
        gl.useProgram(p);
        gl.bindVertexArray(gl.createVertexArray());
        gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, gl.createBuffer());
        gl.bufferData(gl.ELEMENT_ARRAY_BUFFER, new Uint16Array([65535,65535,65535]), gl.STATIC_DRAW);
        gl.clearColor(0,1,0,1);
        gl.clear(gl.COLOR_BUFFER_BIT);
        function draws() {
            const errors = [];
            gl.drawArrays(gl.POINTS,0,0);
            errors.push(gl.getError());
            gl.drawArraysInstanced(gl.POINTS,0,2147483647,0);
            errors.push(gl.getError());
            gl.drawElements(gl.TRIANGLES,3,gl.UNSIGNED_SHORT,0);
            errors.push(gl.getError());
            gl.drawRangeElements(gl.TRIANGLES,0,2,3,gl.UNSIGNED_SHORT,0);
            errors.push(gl.getError());
            gl.drawElementsInstanced(gl.TRIANGLES,3,gl.UNSIGNED_SHORT,0,2);
            errors.push(gl.getError());
            return errors.join();
        }
        const u = gl.createBuffer();
        gl.bindBuffer(gl.UNIFORM_BUFFER,u);
        gl.bufferData(gl.UNIFORM_BUFFER, new Float32Array([1,0,0,1]), gl.STATIC_DRAW);
    </script>"#;
    let (mut e, _) = canvas_render_px(html, "browser_webgl2_empty_draws.html");
    assert_eq!(e.console_eval("gl.getError()"), "0");
    let invalid = e.console_eval("Array(5).fill(gl.INVALID_OPERATION).join()");
    assert_eq!(e.console_eval("draws()"), invalid);
    assert_eq!(
        e.console_eval("gl.bindBufferRange(gl.UNIFORM_BUFFER,0,u,0,8);draws()"),
        invalid
    );
    assert_eq!(
        e.console_eval(
            "gl.bindBufferBase(gl.UNIFORM_BUFFER,0,u);gl.vertexAttribI4i(0,0,0,0,1);draws()"
        ),
        invalid
    );
    assert_eq!(
        e.console_eval("gl.enableVertexAttribArray(0);draws()"),
        invalid
    );
    // Large counts with zero instances and restart-only draws must
    // not fetch from the empty per-instance buffer.
    assert_eq!(
        e.console_eval(
            r#"
        gl.bindBuffer(gl.ARRAY_BUFFER,gl.createBuffer());
        gl.bufferData(gl.ARRAY_BUFFER,0,gl.STATIC_DRAW);
        gl.vertexAttribPointer(0,2,gl.FLOAT,false,0,0);
        gl.vertexAttribDivisor(0,1);
        draws()
    "#
        ),
        "0,0,0,0,0"
    );
    assert_eq!(
        e.console_eval(
            r#"
        var pixel = new Uint8Array(4);
        gl.readPixels(0,0,1,1,gl.RGBA,gl.UNSIGNED_BYTE,pixel);
        [pixel.join(),gl.getError()].join()
    "#
        ),
        "0,255,0,255,0"
    );
    assert_eq!(
        e.console_eval(
            "gl.drawArraysInstanced(gl.POINTS,0,1,1);gl.getError()===gl.INVALID_OPERATION"
        ),
        "true"
    );
    assert_eq!(
        e.console_eval(
            r#"
            gl.bufferSubData(gl.ELEMENT_ARRAY_BUFFER,2,new Uint16Array([0]));
            gl.drawElementsInstanced(gl.POINTS,3,gl.UNSIGNED_SHORT,0,2);
            gl.getError()===gl.INVALID_OPERATION
        "#
        ),
        "true"
    );
}

#[test]
fn webgl2_instanced_framebuffer_readback_and_blit() {
    let html = r#"<body style="margin:0"><canvas width="8" height="4"></canvas><script>
      var c=document.querySelector('canvas'), g=c.getContext('webgl2',{antialias:false});
      function shader(type,src){
        const s=g.createShader(type);
        g.shaderSource(s,'#version 300 es\n'+src);
        g.compileShader(s);
        if(!g.getShaderParameter(s,g.COMPILE_STATUS)) throw Error(g.getShaderInfoLog(s));
        return s;
      }
      var p=g.createProgram();
      g.attachShader(p,shader(g.VERTEX_SHADER,
        'layout(location=2) in vec2 pos; layout(location=0) in vec2 shift; out vec4 tint;'+
        'void main(){gl_Position=vec4(pos+shift,0.0,1.0);tint=vec4(1.0,float(gl_InstanceID),0.0,1.0);}'));
      g.attachShader(p,shader(g.FRAGMENT_SHADER,
        'precision highp float; layout(std140) uniform Paint { vec4 mask; }; in vec4 tint; out vec4 color;'+
        'void main(){color=tint*mask;}'));
      g.linkProgram(p);
      g.useProgram(p);
      var block=g.getUniformBlockIndex(p,'Paint'), u=g.createBuffer();
      g.uniformBlockBinding(p,block,3);
      g.bindBuffer(g.UNIFORM_BUFFER,u);
      g.bufferData(g.UNIFORM_BUFFER,32,g.DYNAMIC_DRAW);
      g.bufferSubData(g.UNIFORM_BUFFER,16,new Float32Array([0.5,1,1,1]));
      g.bindBufferRange(g.UNIFORM_BUFFER,3,u,16,16);
      var vao=g.createVertexArray();
      g.bindVertexArray(vao);
      function attr(i,values){
        g.bindBuffer(g.ARRAY_BUFFER,g.createBuffer());
        g.bufferData(g.ARRAY_BUFFER,new Float32Array(values),g.STATIC_DRAW);
        g.vertexAttribPointer(i,2,g.FLOAT,false,0,0);
        g.enableVertexAttribArray(i);
      }
      attr(2,[-1,-1,0,-1,-1,1]);
      attr(0,[0,0,1,0]);
      g.vertexAttribDivisor(0,1);
      var indices=g.createBuffer();
      g.bindBuffer(g.ELEMENT_ARRAY_BUFFER,indices);
      g.bufferData(g.ELEMENT_ARRAY_BUFFER,new Uint32Array([0,1,2]),g.STATIC_DRAW);
      var tex=g.createTexture(), f=g.createFramebuffer();
      g.bindTexture(g.TEXTURE_2D,tex);
      g.texStorage2D(g.TEXTURE_2D,1,g.RGBA8,8,4);
      g.bindFramebuffer(g.FRAMEBUFFER,f);
      g.framebufferTexture2D(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0,g.TEXTURE_2D,tex,0);
      function pixel(x,y){
        const v=new Uint8Array(4);
        g.readPixels(x,y,1,1,g.RGBA,g.UNSIGNED_BYTE,v);
        return v.join();
      }
      function draw(){g.drawElementsInstanced(g.TRIANGLES,3,g.UNSIGNED_INT,0,2)}
      draw();
    </script>"#;
    let (mut e, at) = canvas_render_px(html, "browser_webgl2_instanced.html");
    assert_eq!(e.console_eval("[g.getProgramParameter(p,g.LINK_STATUS),g.getAttribLocation(p,'pos'),block,g.getActiveUniformBlockParameter(p,block,g.UNIFORM_BLOCK_DATA_SIZE),g.getIndexedParameter(g.UNIFORM_BUFFER_BINDING,3)===u,g.getError()].join()"),"true,2,0,16,true,0");
    assert_eq!(e.console_eval("[g.checkFramebufferStatus(g.FRAMEBUFFER)===g.FRAMEBUFFER_COMPLETE,pixel(0,0),pixel(4,0),pixel(7,3),g.getError()].join()"),"true,128,0,0,255,128,255,0,255,0,0,0,0,0");
    assert_eq!(
        e.console_eval("g.bindFramebuffer(g.READ_FRAMEBUFFER,null);pixel(4,0)"),
        "0,0,0,0"
    );
    assert_eq!(e.console_eval("g.bindFramebuffer(g.READ_FRAMEBUFFER,f);g.bindFramebuffer(g.DRAW_FRAMEBUFFER,null);g.blitFramebuffer(0,0,8,4,0,0,8,4,g.COLOR_BUFFER_BIT,g.NEAREST);g.getError()"),"0");
    assert_eq!(at(e.render(), 4, 3), [128, 255, 0, 255]);
    assert_eq!(e.console_eval("g.bindVertexArray(null);draw();[g.getError()===g.INVALID_OPERATION,g.getVertexAttrib(0,g.VERTEX_ATTRIB_ARRAY_DIVISOR),g.getParameter(g.ELEMENT_ARRAY_BUFFER_BINDING)===null].join()"),"true,0,true");
    assert_eq!(e.console_eval("g.bindVertexArray(vao);[g.getParameter(g.ELEMENT_ARRAY_BUFFER_BINDING)===indices,g.getVertexAttrib(0,g.VERTEX_ATTRIB_ARRAY_DIVISOR)].join()"),"true,1");
    assert_eq!(e.console_eval("g.bindBufferRange(g.UNIFORM_BUFFER,3,u,16,8);draw();g.getError()===g.INVALID_OPERATION"),"true");
    assert_eq!(e.console_eval("g.bindBufferRange(g.UNIFORM_BUFFER,3,u,16,16);g.drawArraysInstanced(g.TRIANGLES,0,3,3);g.getError()===g.INVALID_OPERATION"),"true");
    assert_eq!(
        e.console_eval("g.drawArraysInstanced(g.TRIANGLES,0,3,2);g.getError()"),
        "0"
    );
    assert_eq!(
        e.console_eval(
            r#"
      g.bindFramebuffer(g.FRAMEBUFFER,f);
      g.colorMask(false,true,true,false);
      g.clearColor(0,0,1,0);
      g.clear(g.COLOR_BUFFER_BIT);
      g.enable(g.CULL_FACE);
      g.cullFace(g.BACK);
      g.frontFace(g.CW);
      draw();
      [g.getParameter(g.COLOR_WRITEMASK).join(),pixel(0,0),g.getError()].join()
    "#
        ),
        "false,true,true,false,128,0,255,255,0"
    );
    assert_eq!(
        e.console_eval(
            r#"
      g.bindFramebuffer(g.DRAW_FRAMEBUFFER,null);
      g.colorMask(false,false,false,false);
      g.blitFramebuffer(0,0,8,4,0,0,8,4,g.COLOR_BUFFER_BIT,g.NEAREST);
      g.bindFramebuffer(g.READ_FRAMEBUFFER,null);
      [pixel(0,0),g.getError()].join()
    "#
        ),
        "128,0,255,255,0"
    );
    assert_eq!(
        e.console_eval(
            r#"
      g.bindFramebuffer(g.FRAMEBUFFER,f);
      g.colorMask(true,true,true,true);
      g.frontFace(g.CCW);
      draw();
      [pixel(0,0),g.getError()].join()
    "#
        ),
        "128,0,0,255,0"
    );
    assert_eq!(
        e.console_eval(
            r#"
      var q=g.createQuery(), mode=g.ANY_SAMPLES_PASSED;
      g.beginQuery(mode,q);
      draw();
      g.endQuery(mode);
      var fence=g.fenceSync(g.SYNC_GPU_COMMANDS_COMPLETE,0);
      [g.isQuery(q),g.getQueryParameter(q,g.QUERY_RESULT_AVAILABLE),
       g.clientWaitSync(fence,0,0)===g.TIMEOUT_EXPIRED,g.getError()].join()
    "#
        ),
        "true,false,true,0"
    );
    e.tick();
    assert_eq!(
        e.console_eval(
            r#"
      [g.getQueryParameter(q,g.QUERY_RESULT_AVAILABLE),g.getQueryParameter(q,g.QUERY_RESULT),
       g.getSyncParameter(fence,g.SYNC_STATUS)===g.SIGNALED,g.getError()].join()
    "#
        ),
        "true,1,true,0"
    );
    assert_eq!(
        e.console_eval(
            r#"
      g.beginQuery(mode,q);
      g.frontFace(g.CW);
      draw();
      g.endQuery(mode);
      g.deleteSync(fence);
      [g.isSync(fence),g.getQueryParameter(q,g.QUERY_RESULT_AVAILABLE),g.getError()].join()
    "#
        ),
        "false,false,0"
    );
    e.tick();
    assert_eq!(e.console_eval("g.getQueryParameter(q,g.QUERY_RESULT)"), "0");
}

#[test]
fn webgl2_cube_attachment_requires_all_faces_through_max_level() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=2 height=2></canvas>",
        "browser_webgl2_cube_chain.html",
    );
    assert_eq!(
        e.console_eval(
            r#"
        var g=document.querySelector('canvas').getContext('webgl2');
        var c=g.TEXTURE_CUBE_MAP,x=g.TEXTURE_CUBE_MAP_POSITIVE_X,t=g.createTexture();
        g.bindTexture(c,t);
        g.texParameteri(c,g.TEXTURE_BASE_LEVEL,1);
        g.texParameteri(c,g.TEXTURE_MIN_FILTER,g.NEAREST);
        function face(i,l,n,format) {
            g.texImage2D(x+i,l,format,n,n,0,format===g.RGB8?g.RGB:g.RGBA,g.UNSIGNED_BYTE,null);
        }
        for(var i=0;i<6;i++) {
            face(i,1,4,g.RGBA8);
            face(i,2,2,g.RGBA8);
            if(i!==5) face(i,3,1,g.RGBA8);
        }
        g.bindFramebuffer(g.FRAMEBUFFER,g.createFramebuffer());
        g.framebufferTexture2D(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0,x+2,t,2);
        function status(expected) {return g.checkFramebufferStatus(g.FRAMEBUFFER)===expected}
        var bad=g.FRAMEBUFFER_INCOMPLETE_ATTACHMENT,ok=g.FRAMEBUFFER_COMPLETE;
        var checks=[status(bad),g.getError()===g.NO_ERROR];
        g.clearColor(1,0,0,1);
        g.clear(g.COLOR_BUFFER_BIT);
        checks.push(g.getError()===g.INVALID_FRAMEBUFFER_OPERATION);
        g.texParameteri(c,g.TEXTURE_MAX_LEVEL,2);
        var pixel=new Uint8Array(4);
        g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,pixel);
        checks.push(status(ok),pixel[0]===0,g.getError()===g.NO_ERROR);
        g.texParameteri(c,g.TEXTURE_MAX_LEVEL,3);
        face(5,3,2,g.RGBA8);
        checks.push(status(bad));
        face(5,3,1,g.RGB8);
        checks.push(status(bad));
        face(5,3,1,g.RGBA);
        checks.push(status(ok));
        face(4,1,4,g.RGB8);
        checks.push(status(bad));
        face(4,1,4,g.RGBA);
        g.generateMipmap(c);
        checks.push(status(ok),g.getError()===g.NO_ERROR);
        checks.join(',')
    "#
        ),
        "true,true,true,true,true,true,true,true,true,true,true,true"
    );
}

#[test]
fn webgl2_multisample_resolve_matches_effective_texture_format() {
    let (mut e, _) = canvas_render_px(
        "<canvas width=2 height=2></canvas>",
        "browser_webgl2_resolve_format.html",
    );
    assert_eq!(e.console_eval(r#"
        var g=document.querySelector('canvas').getContext('webgl2',{antialias:false});
        var c=g.TEXTURE_2D,a=g.COLOR_ATTACHMENT0,r=g.RENDERBUFFER;
        var src=g.createFramebuffer(),dst=g.createFramebuffer(),t=g.createTexture(),rb=g.createRenderbuffer();
        g.bindTexture(c,t);
        g.bindRenderbuffer(r,rb);
        g.bindFramebuffer(g.FRAMEBUFFER,src);
        g.renderbufferStorageMultisample(r,2,g.RGBA8,2,2);
        g.framebufferRenderbuffer(g.FRAMEBUFFER,a,r,rb);
        g.clearColor(1,0,0,1);
        g.clear(g.COLOR_BUFFER_BIT);
        g.bindFramebuffer(g.DRAW_FRAMEBUFFER,dst);
        g.framebufferTexture2D(g.DRAW_FRAMEBUFFER,a,c,t,0);
        function resolve(format) {
            g.texImage2D(c,0,format,2,2,0,format,g.UNSIGNED_BYTE,null);
            g.bindFramebuffer(g.READ_FRAMEBUFFER,src);
            g.blitFramebuffer(0,0,2,2,0,0,2,2,g.COLOR_BUFFER_BIT,g.NEAREST);
            var err=g.getError(),pixel=new Uint8Array(4);
            g.bindFramebuffer(g.READ_FRAMEBUFFER,dst);
            g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,pixel);
            return [err,pixel[0],g.getError()];
        }
        [resolve(g.RGB),resolve(g.RGBA)].join(',')
    "#),"1282,0,0,0,255,0");
}

#[test]
fn webgl2_multisample_destination_and_mip_attachment_validation() {
    let (mut e, _) = canvas_render_px(
        "<canvas width='2' height='2'></canvas>",
        "browser_webgl2_blit_errors.html",
    );
    assert_eq!(e.console_eval(r#"
        var g=document.querySelector('canvas').getContext('webgl2',{antialias:true});
        var f=g.createFramebuffer(),t=g.createTexture();
        g.bindFramebuffer(g.READ_FRAMEBUFFER,f);
        g.bindTexture(g.TEXTURE_2D,t);
        g.texImage2D(g.TEXTURE_2D,1,g.RGBA,2,2,0,g.RGBA,g.UNSIGNED_BYTE,null);
        g.framebufferTexture2D(g.READ_FRAMEBUFFER,g.COLOR_ATTACHMENT0,g.TEXTURE_2D,t,1);
        var missing=g.checkFramebufferStatus(g.READ_FRAMEBUFFER)===g.FRAMEBUFFER_INCOMPLETE_ATTACHMENT;
        g.texParameteri(g.TEXTURE_2D,g.TEXTURE_BASE_LEVEL,1);
        var complete=g.checkFramebufferStatus(g.READ_FRAMEBUFFER)===g.FRAMEBUFFER_COMPLETE;
        g.blitFramebuffer(0,0,2,2,0,0,2,2,g.COLOR_BUFFER_BIT,g.NEAREST);
        var rejected=g.getError()===g.INVALID_OPERATION;
        var threw=false;try{g.samplerParameteri(null,g.TEXTURE_MAG_FILTER,g.NEAREST)}catch(e){threw=e instanceof TypeError}
        [missing,complete,rejected,threw,g.getError()].join();
    "#),"true,true,true,true,0");
}

#[test]
fn webgl2_readonly_attributes_validate_receivers_and_keep_the_canvas() {
    let (mut e, _) = canvas_render_px(
        r#"<canvas width="3" height="2"></canvas><script>
        var canvas=document.querySelector('canvas'), g=canvas.getContext('webgl2');
        var f=g.getShaderPrecisionFormat(g.VERTEX_SHADER,g.HIGH_FLOAT);
        var p=g.createProgram();
        function attach(stage,source){
            let s=g.createShader(stage);
            g.shaderSource(s,'#version 300 es\n'+source);
            g.compileShader(s);
            g.attachShader(p,s);
        }
        attach(g.VERTEX_SHADER,'in vec4 pos; out vec4 tint; void main(){gl_Position=pos;tint=pos;}');
        attach(g.FRAGMENT_SHADER,'precision highp float; in vec4 tint; out vec4 c; void main(){c=tint;}');
        g.transformFeedbackVaryings(p,['tint'],g.SEPARATE_ATTRIBS);
        g.linkProgram(p);
        var a=g.getActiveAttrib(p,0), v=g.getTransformFeedbackVarying(p,0);
        g.deleteProgram(p);
        function getter(proto,key,instance,value){
            const d=Object.getOwnPropertyDescriptor(proto,key);
            if(!d||d.set||!d.enumerable||!d.configurable||Object.hasOwn(instance,key)
                ||d.get.call(instance)!==value) return false;
            try{d.get.call(Object.create(proto));}catch(e){return e instanceof TypeError;}
            return false;
        }
        </script>"#,
        "webgl2-readonly-attributes.html",
    );
    assert_eq!(e.console_eval(r#"
        [getter(WebGL2RenderingContext.prototype,'canvas',g,canvas),
         getter(WebGLShaderPrecisionFormat.prototype,'precision',f,23),
         getter(WebGLActiveInfo.prototype,'name',a,'pos'),
         getter(WebGLActiveInfo.prototype,'type',a,g.FLOAT_VEC4),
         getter(WebGLActiveInfo.prototype,'size',v,1),
         !Object.getOwnPropertyDescriptor(WebGL2RenderingContext.prototype,'TRIANGLES').configurable,
         !Object.getOwnPropertyDescriptor(WebGL2RenderingContext,'UNIFORM_BUFFER').configurable,
         g.getError()===g.NO_ERROR].every(Boolean)
    "#),"true");
    assert_eq!(
        e.console_eval(
            r#"
        var nested;
        g.getExtension({toString(){nested=g.canvas;return 'missing';}});
        Object.defineProperty(g,'canvas',{value:document.createElement('canvas')});
        canvas.width=5;
        [nested===canvas,g.drawingBufferWidth,g.drawingBufferHeight,
         g.getShaderPrecisionFormat(g.FLOAT,g.HIGH_FLOAT)===null,
         g.getError()===g.INVALID_ENUM].join()
    "#
        ),
        "true,5,2,true,true"
    );
}

#[test]
fn webgl2_context_modes_and_invalid_operations() {
    let (mut e, _) = canvas_render_px("<canvas></canvas>", "browser_webgl2_modes.html");
    assert_eq!(e.console_eval(r#"
        var c=document.querySelector("canvas"),g=c.getContext("webgl2"),one=document.createElement('canvas').getContext('webgl');
        [g instanceof WebGL2RenderingContext,g instanceof WebGLRenderingContext,c.getContext('webgl2')===g,c.getContext('webgl')===null,c.getContext('2d')===null,
         typeof one.createVertexArray,typeof one.UNIFORM_BUFFER,g.getExtension('OES_element_index_uint')===null,
         g.getParameter(g.VERSION).startsWith('WebGL 2.0'),g.getParameter(g.SHADING_LANGUAGE_VERSION).startsWith('WebGL GLSL ES 3.00')].join()
    "#),"true,false,true,true,true,undefined,undefined,true,true,true");
    assert_eq!(e.console_eval(r#"
        [WebGLRenderingContext.POINTS,one.POINTS,WebGL2RenderingContext.POINTS,g.POINTS,
         typeof WebGLRenderingContext.UNIFORM_BUFFER,WebGL2RenderingContext.UNIFORM_BUFFER===g.UNIFORM_BUFFER].join()
    "#),"0,0,0,0,undefined,true");
    assert_eq!(
        e.console_eval(
            r#"
        function compile(gl,src){
            let s=gl.createShader(gl.VERTEX_SHADER);
            gl.shaderSource(s,'#version 300 es\n'+src+' void main(){gl_Position=vec4(p,0.0,1.0);}');
            gl.compileShader(s);return gl.getShaderParameter(s,gl.COMPILE_STATUS);
        }
        [compile(one,'in vec2 p;'),compile(g,'attribute vec2 p;'),compile(g,'in vec2 p;')].join()
    "#
        ),
        "false,false,true"
    );
    assert_eq!(e.console_eval("var f=g.createFramebuffer();g.bindFramebuffer(g.FRAMEBUFFER,f);g.clear(g.COLOR_BUFFER_BIT);[g.checkFramebufferStatus(g.FRAMEBUFFER)===g.FRAMEBUFFER_INCOMPLETE_MISSING_ATTACHMENT,g.getError()===g.INVALID_FRAMEBUFFER_OPERATION].join()"),"true,true");
    assert_eq!(e.console_eval("var t=g.createTexture();g.bindTexture(g.TEXTURE_2D,t);g.texImage2D(g.TEXTURE_2D,0,g.RG8,1,1,0,g.RG,g.UNSIGNED_BYTE,new Uint8Array([5,9]));g.framebufferTexture2D(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0,g.TEXTURE_2D,t,0);var v=new Uint8Array(4);g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,v);[v.join(),g.getError()].join()"),"5,9,0,255,0");
    assert_eq!(e.console_eval("var vao=g.createVertexArray();g.bindVertexArray(vao);g.deleteVertexArray(vao);g.bindVertexArray(vao);[g.isVertexArray(vao),g.getError()===g.INVALID_OPERATION,g.getParameter(g.VERTEX_ARRAY_BINDING)===null].join()"),"false,true,true");
    assert_eq!(
        e.console_eval("g.drawArraysInstanced(g.TRIANGLES,0,3,-1);g.getError()===g.INVALID_VALUE"),
        "true"
    );
}

#[test]
fn webgl2_image_bitmap_alpha_uses_creation_options_for_both_unpack_modes() {
    let (mut e, _) = canvas_render_px(
        r#"<canvas width="1" height="1"></canvas><script>
        const g=document.querySelector('canvas').getContext('webgl2');
        const image=new ImageData(new Uint8ClampedArray([200,100,50,128]),1,1);
        const pixels=[];
        g.bindFramebuffer(g.FRAMEBUFFER,g.createFramebuffer());
        g.bindTexture(g.TEXTURE_2D,g.createTexture());
        for(const mode of ['none','premultiply','default']){
            createImageBitmap(image,{premultiplyAlpha:mode}).then(bitmap=>{
                for(const flag of [false,true]){
                    g.pixelStorei(g.UNPACK_PREMULTIPLY_ALPHA_WEBGL,flag);
                    g.texImage2D(g.TEXTURE_2D,0,g.RGBA8,g.RGBA,g.UNSIGNED_BYTE,bitmap);
                    g.framebufferTexture2D(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0,g.TEXTURE_2D,g.getParameter(g.TEXTURE_BINDING_2D),0);
                    const px=new Uint8Array(4);
                    g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,px);
                    pixels.push(px.join());
                }
            });
        }
        </script>"#,
        "browser_webgl2_bitmap_alpha.html",
    );
    assert_eq!(
        e.console_eval("pixels.join('|')"),
        "200,100,50,128|200,100,50,128|100,50,25,128|100,50,25,128|100,50,25,128|100,50,25,128"
    );
    assert_eq!(e.console_eval("g.getError()"), "0");
}

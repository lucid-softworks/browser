// Installed only in extension-owned contexts. The native closure is bound to
// one endpoint, so JS cannot select another extension's identity or privileges.
(function (invoke) {
  "use strict";
  delete globalThis.__extensionCall;
  function call(op, args) {
    const reply = JSON.parse(invoke(JSON.stringify({op, args})));
    if (reply.error) throw new Error(reply.error);
    return reply.value;
  }
  const config = call("config");
  const manifest = config.manifest;
  function event() {
    const listeners = new Set();
    return {
      addListener(fn) { listeners.add(fn); },
      removeListener(fn) { listeners.delete(fn); },
      hasListener(fn) { return listeners.has(fn); },
      hasListeners() { return listeners.size !== 0; },
      emit(...args) { return Array.from(listeners, fn => fn(...args)); }
    };
  }
  if (config.userMessaging) {
    const runtime = {id:config.id};
    globalThis.chrome = {runtime};
    const pending = new Map(), ports = new Map();
    let next = 0;
    runtime.sendMessage = (message, options, callback) => {
      const token = ++next;
      const promise = new Promise((resolve, reject) => {
        call("message", {message, token});
        pending.set(token, {resolve, reject});
      });
      const cb = typeof options === "function" ? options : callback;
      if (!cb) return promise;
      promise.then(cb, error => {
        runtime.lastError = {message:String(error.message || error)};
        try { cb(); } finally { delete runtime.lastError; }
      });
    };
    runtime.connect = (info={}) => {
      const name = info.name || "";
      const id = call("connect", {name});
      const port = {name, onMessage:event(), onDisconnect:event(),
        postMessage(message) { call("post", {port:id, message}); },
        disconnect() { if (ports.delete(id)) call("disconnect", {port:id}); }
      };
      ports.set(id,port);
      return port;
    };
    globalThis.__extensionEvent = json => {
      const e=JSON.parse(json);
      if (e.type==="response") {
        const reply=pending.get(e.token);
        if (!reply) return;
        pending.delete(e.token);
        if (e.error) reply.reject(new Error(e.error)); else reply.resolve(e.value);
      } else {
        const port=ports.get(e.port);
        if (!port) return;
        if (e.type==="post") port.onMessage.emit(e.message,port);
        if (e.type==="disconnect") {ports.delete(e.port);port.onDisconnect.emit(port);}
      }
    };
    return;
  }
  const messages = event(), changes = event(), clicked = event();
  const created = event(), removed = event();
  const installed = event(), startup = event(), activated = event(), updated = event();
  const runtime = {
    id: config.id, onSuspend:event(), onSuspendCanceled:event(), onMessage: messages, onInstalled: installed, onStartup: startup,
    getManifest: () => JSON.parse(JSON.stringify(manifest)),
    getURL: path => new URL(String(path), "chrome-extension://" + config.id + "/").href
  };
  const chrome = globalThis.chrome = {runtime};
  chrome.extension = {
    getURL: runtime.getURL, inIncognitoContext: false,
    isAllowedFileSchemeAccess: cb => result(Promise.resolve(false), cb),
    isAllowedIncognitoAccess: cb => result(Promise.resolve(false), cb)
  };
  const locale = navigator.language;
  chrome.i18n = {
    getUILanguage: () => locale,
    detectLanguage:(text,cb)=>api("detectLanguage",{text},cb),
    getMessage(name, substitutions = []) {
      if (name === "@@extension_id") return runtime.id;
      if (name === "@@ui_locale") return locale.replace("-", "_");
      if (name === "@@bidi_dir") return "ltr";
      if (name === "@@bidi_reversed_dir") return "rtl";
      if (name === "@@bidi_start_edge") return "left";
      if (name === "@@bidi_end_edge") return "right";
      const entry = config.messages[String(name).toLowerCase()];
      if (!entry || typeof entry.message !== "string") return "";
      const values = Array.isArray(substitutions) ? substitutions : [substitutions];
      const placeholders = entry.placeholders || {};
      return entry.message.replace(/\$([a-zA-Z_][a-zA-Z_0-9]*)\$/g, (_, key) => {
        const item = placeholders[Object.keys(placeholders).find(k => k.toLowerCase() === key.toLowerCase())];
        return item ? item.content : "";
      }).replace(/\$([1-9])/g, (_, n) => String(values[n - 1] ?? ""));
    }
  };
  for (const [obj, key] of [[manifest,"name"], [manifest,"short_name"], [manifest,"description"],
                            [manifest.action,"default_title"], [manifest.browser_action,"default_title"]]) {
    if (typeof obj?.[key] === "string") {
      obj[key] = obj[key].replace(/__MSG_([\w@]+?)__/g, (token, name) => chrome.i18n.getMessage(name) || token);
    }
  }
  const origin = "chrome-extension://" + config.id + "/";
  function resource(input) {
    const url = new URL(String(input), location.href);
    if (!url.href.startsWith(origin)) throw new Error("Invalid package URL");
    return call("resource", {path: decodeURIComponent(url.pathname.slice(1))});
  }
  function byteResponse(reply) {
    const raw = atob(reply.body);
    const bytes = new Uint8Array(raw.length);
    for (let i=0; i<bytes.length; i++) bytes[i] = raw.charCodeAt(i);
    const response = new Response(new TextDecoder().decode(bytes), reply);
    response.arrayBuffer = async () => { response.bodyUsed = true; return bytes.slice().buffer; };
    response.blob = async () => {
      response.bodyUsed = true;
      return new Blob([bytes], {type:response.headers.get("content-type") || ""});
    };
    response.clone = () => byteResponse(reply);
    Object.defineProperty(response, "body", {get() {
      return this.__bodyStream || (this.__bodyStream = new ReadableStream({
        start(controller) { controller.enqueue(bytes.slice()); controller.close(); }
      }));
    }});
    return response;
  }
  async function requestBody(body, headers) {
    if (body == null) return null;
    if (body instanceof Blob) {
      if (body.type && !headers.has("content-type")) headers.set("content-type", body.type);
      body = await body.arrayBuffer();
    }
    if (!(body instanceof ArrayBuffer) && !ArrayBuffer.isView(body)) {
      const payload = new Response(body);
      if (!headers.has("content-type")) headers.set("content-type",
        payload.headers.get("content-type") || "text/plain;charset=UTF-8");
      body = new TextEncoder().encode(await payload.text());
    }
    const bytes = body instanceof ArrayBuffer ? new Uint8Array(body)
      : new Uint8Array(body.buffer, body.byteOffset, body.byteLength);
    if (bytes.length > 2097152) throw new TypeError("Request exceeds 2 MiB");
    let raw = "";
    for (let i=0; i<bytes.length; i+=4096) raw += String.fromCharCode(...bytes.subarray(i,i+4096));
    return btoa(raw);
  }
  const pageFetch = globalThis.fetch;
  globalThis.fetch = async function(input, options) {
    const url = new URL(String(input.url || input), location.href);
    if (url.href.startsWith(origin)) {
      const file = call("resource", {path:decodeURIComponent(url.pathname.slice(1)), binary:true});
      return byteResponse({...file, url:url.href});
    }
    if (config.privileged) {
      const request = new Request(input, options);
      if (request.credentials === "include") throw new TypeError("Page credentials unavailable");
      const body = await requestBody(request.body, request.headers);
      const headers = [];
      request.headers.forEach((value, key) => headers.push([key, value]));
      return byteResponse(await send("fetch", {url:url.href, method:request.method,
        headers, body, redirect:request.redirect}));
    }
    return pageFetch(input, options);
  };
  function networkEntry(entry) {
    entry.getContent = cb => {
      const value = api("content", {requestId:entry._requestId})
        .then(r => [r.body, r.base64Encoded ? "base64" : ""]);
      if (typeof cb === "function") return result(value, pair => pair ? cb(...pair) : cb());
      return value;
    };
    return entry;
  }
  if (config.privileged) {
    globalThis.importScripts = (...files) => {
      for (const file of files) (0, eval)(resource(file));
    };
  }
  const ports = new Map();
  function makePort(id, name, sender) {
    const port = {
      name: name || "", sender, onMessage: event(), onDisconnect: event(),
      postMessage(message) { call("post", {port:id, message}); },
      disconnect() {
        if (ports.delete(id)) call("disconnect", {port:id});
      }
    };
    ports.set(id, port);
    return port;
  }
  runtime.onConnect = event();
  runtime.onConnectExternal = event();
  runtime.connect = (extensionId, info = {}) => {
    if (typeof extensionId !== "string") { info = extensionId || {}; extensionId = config.id; }
    const op = extensionId === config.id ? "connect" : "externalConnect";
    return makePort(call(op, {extensionId, name:info.name}), info.name);
  };
  function result(promise, cb) {
    if (typeof cb !== "function") return promise;
    promise.then(value => cb(value), err => {
      runtime.lastError = {message: String(err.message || err)};
      try { cb(); } finally { delete runtime.lastError; }
    });
  }
  function api(op, args, cb) {
    return result(new Promise(resolve => resolve(call(op, args))), cb);
  }
  let next = 0;
  const pending = new Map();
  const requestListeners = new Map();
  let nextRequestListener = 0;
  function send(op, args, cb) {
    const token = ++next;
    return result(new Promise((resolve, reject) => {
      call(op, {...args, token});
      pending.set(token, {resolve, reject,peer:op==="rtc"?args.peer:undefined});
    }), cb);
  }
  runtime.getPlatformInfo = cb => result(Promise.resolve({...config.platform}), cb);
  chrome.i18n.getAcceptLanguages = cb => result(Promise.resolve([...navigator.languages]), cb);
  runtime.onMessageExternal = event();
  runtime.sendMessage = function(message, options, cb, externalCallback) {
    if (typeof message === "string" && /^[a-p]{32}$/.test(message) &&
        arguments.length >= 2 && typeof options !== "function") {
      const callback = externalCallback || cb;
      return message === config.id ? send("message", {message:options}, callback)
        : send("external", {extensionId:message, message:options}, callback);
    }
    return send("message", {message}, cb || options);
  };
  if (manifest.manifest_version === 2) {
    Object.assign(chrome.extension, {
      connect:runtime.connect, onConnect:runtime.onConnect, onConnectExternal:runtime.onConnectExternal,
      sendMessage:runtime.sendMessage, onMessage:messages, onMessageExternal:runtime.onMessageExternal,
      sendRequest:runtime.sendMessage, onRequest:messages, onRequestExternal:runtime.onMessageExternal
    });
    Object.defineProperty(chrome.extension, "lastError", {get:()=>runtime.lastError});
  }
  if (config.storage) {
    chrome.storage = {onChanged: changes};
    for (const area of config.areas) {
      const onChanged = event();
      changes.addListener((diff, name) => { if (name === area) onChanged.emit(diff); });
      chrome.storage[area] = {
        onChanged,
        get(keys, cb) {
          if (typeof keys === "function") { cb = keys; keys = null; }
          return api("get", {area, keys}, cb);
        },
        setAccessLevel: (options, cb) => api("access", {area, accessLevel:options.accessLevel}, cb),
        getKeys: cb => api("keys", {area}, cb),
        getBytesInUse(keys, cb) {
          if (typeof keys === "function") { cb = keys; keys = null; }
          return api("bytes", {area, keys}, cb);
        },
        set(items, cb) { return api("set", {area, items}, cb); },
        remove(keys, cb) { return api("remove", {area, keys}, cb); },
        clear(cb) { return api("clear", {area}, cb); }
      };
    }
  }
  const statusChanged = event();
  const peerMedia={};
  const handlePeer=config.rtc?installPeers(call,send,peerMedia):null;
  if (config.video || config.rtc) {
    const streams = new Map();
    class VideoFrame {
      constructor(frame,init) {
        this.format = "RGBA";
        if(init){
          const {format,codedWidth:w,codedHeight:h,timestamp}=init;
          if(format!=="RGBA"||!Number.isInteger(w)||!Number.isInteger(h)||w<1||h<1||w>640||h>360||!Number.isSafeInteger(timestamp)||timestamp<0)
            throw TypeError("Expected a timestamped RGBA frame up to 640 by 360");
          const bytes=ArrayBuffer.isView(frame)?new Uint8Array(frame.buffer,frame.byteOffset,frame.byteLength):new Uint8Array(frame);
          if(bytes.length!==w*h*4)throw TypeError("Incorrect frame length");
          this.codedWidth=this.displayWidth=w;this.codedHeight=this.displayHeight=h;
          this.timestamp=timestamp;this.data="";
          for(let i=0;i<bytes.length;i+=4096)this.data+=String.fromCharCode(...bytes.subarray(i,i+4096));
          return;
        }
        this.timestamp = frame.timestamp;
        this.codedWidth = this.displayWidth = frame.width;
        this.codedHeight = this.displayHeight = frame.height;
        this.data = atob(frame.rgba);
      }
      allocationSize() { if (this.data == null) throw Error("Frame closed"); return this.data.length; }
      async copyTo(destination) {
        const bytes = ArrayBuffer.isView(destination)
          ? new Uint8Array(destination.buffer, destination.byteOffset, destination.byteLength)
          : new Uint8Array(destination);
        if (bytes.length < this.allocationSize()) throw Error("Buffer too small");
        for(let i=0;i<this.data.length;i++)bytes[i]=this.data.charCodeAt(i);
        return [{offset:0,stride:this.codedWidth*4}];
      }
      close() { this.data = null; }
    }
    class AudioData {
      constructor(frame){
        this.timestamp=frame.timestamp;this.format="s16";this.numberOfChannels=1;this.sampleRate=48000;
        if(frame.data!==undefined){
          if(frame.sampleRate!==48000||frame.numberOfChannels!==1||!["s16","s16-planar"].includes(frame.format))
            throw new DOMException("Expected mono 48 kHz s16 audio","NotSupportedError");
          const view=ArrayBuffer.isView(frame.data)?new Uint8Array(frame.data.buffer,frame.data.byteOffset,frame.data.byteLength):new Uint8Array(frame.data);
          if(!Number.isInteger(frame.numberOfFrames)||frame.numberOfFrames<1||frame.numberOfFrames>9600||view.length!==frame.numberOfFrames*2)
            throw TypeError("Invalid frame length");
          this.samples=new Int16Array(view.slice().buffer);
          this.numberOfFrames=frame.numberOfFrames;
          this.duration=Math.round(this.numberOfFrames*1e6/48000);
          return;
        }
        const raw=atob(frame.pcm);
        const data=new Uint8Array(raw.length);
        for(let i=0;i<raw.length;i++)data[i]=raw.charCodeAt(i);
        this.samples=new Int16Array(data.buffer);
        this.numberOfFrames=this.samples.length;
        this.duration=Math.round(this.numberOfFrames*1e6/48000);
      }
      allocationSize(options={}){
        if(!this.samples)throw new DOMException("Audio closed","InvalidStateError");
        const {planeIndex=0,frameOffset=0,frameCount=this.numberOfFrames-frameOffset,format="s16"}=options;
        if(planeIndex!==0 || !Number.isInteger(frameOffset)||frameOffset<0||!Number.isInteger(frameCount)||
           frameCount<0||frameOffset+frameCount>this.numberOfFrames)throw RangeError("Invalid audio range");
        if(!["s16","s16-planar","f32","f32-planar"].includes(format))throw TypeError("Unsupported audio format");
        return frameCount*(format.startsWith("f32")?4:2);
      }
      copyTo(destination,options={}){
        const size=this.allocationSize(options);
        if(destination.byteLength<size)throw RangeError("Buffer too small");
        const start=options.frameOffset||0, floats=options.format?.startsWith("f32");
        const view=new DataView(destination.buffer||destination,destination.byteOffset||0,size);
        for(let i=0;i<size/(floats?4:2);i++){
          if(floats)view.setFloat32(i*4,this.samples[start+i]/32768,true);
          else view.setInt16(i*2,this.samples[start+i],true);
        }
      }
      close(){this.samples=null;}
    }
    function videoBounds(constraints) {
      const bound = (name, legacy, max) => {
        const option = constraints[name];
        if (option?.min > max || option?.max < 1 || option?.exact !== undefined) {
          throw new DOMException("Unsupported " + name, "OverconstrainedError");
        }
        const value = constraints[legacy] ?? option?.max ?? option?.ideal ?? option;
        return Number.isFinite(value) ? Math.min(max, Math.max(1, Math.floor(value))) : undefined;
      };
      return {width:bound("width","maxWidth",640), height:bound("height","maxHeight",360),
        fps:bound("frameRate","maxFrameRate",10)};
    }
    let serial=0;
    const sources=new WeakMap();
    class MediaStreamTrack extends EventTarget {
      constructor(key,info,constraints,kind) {
        super(); this.key=key; this.id=key+"-"+kind; this.kind=kind;
        this.label=info.displaySurface==="browser" ? "Tab "+info.tab :
          info.displaySurface==="window" ? "Browser window" : "Entire screen";
        sources.set(this,new Set([this]));
        this.enabled=true; this.muted=false; this.readyState="live";
        this.settings=kind==="audio"?{sampleRate:48000,channelCount:1,sampleSize:16}:
          {frameRate:info.frameRate,displaySurface:info.displaySurface};
        this.constraints=constraints;
      }
      clone(){
        const copy=new MediaStreamTrack(this.key,this.settings,this.getConstraints(),this.kind);
        copy.id=this.key+"-"+this.kind+"-"+(++serial);
        copy.label=this.label;copy.settings=this.getSettings();
        copy.enabled=this.enabled;copy.readyState=this.readyState;
        const siblings=sources.get(this);
        if(copy.readyState==="live"){
          siblings.add(copy);sources.set(copy,siblings);
        }
        return copy;
      }
      getCapabilities() {
        if(this.kind==="audio")return {sampleRate:{min:48000,max:48000},channelCount:{min:1,max:1},sampleSize:{min:16,max:16}};
        return {width:{min:1,max:640},height:{min:1,max:360},frameRate:{min:1,max:10},displaySurface:this.settings.displaySurface};
      }
      getConstraints() { return JSON.parse(JSON.stringify(this.constraints)); }
      async applyConstraints(constraints={}) {
        if(this.kind==="audio"){
          for(const [key,value] of Object.entries(this.settings)){
            const c=constraints[key];
            if(c && (c.min>value||c.max<value||(c.exact!==undefined&&c.exact!==value)))throw new DOMException("Unsupported "+key,"OverconstrainedError");
          }
          this.constraints=constraints;return;
        }
        const info=await api("video",{method:"constraints",streamId:this.key,...videoBounds(constraints)});
        this.settings.frameRate=info.frameRate;
        this.constraints=constraints;
      }
      getSettings(){return {...this.settings};}
      stop(){
        if (this.readyState==="ended") return;
        this.readyState="ended";
        this.dispatchEvent(new Event("inactive"));
        const siblings=sources.get(this);
        siblings.delete(this);
        if(siblings.size)return;
        if(siblings.frames){siblings.frames.end();return;}
        try { call("video",{method:"stopTrack",kind:this.kind,streamId:this.key}); } catch(_) {}
      }
    }
    class MediaStream extends EventTarget {
      constructor(input=[]){
        super();this.tracks=[];this.id="stream-"+(++serial);
        for(const track of input instanceof MediaStream?input.getTracks():input)this.addTrack(track);
      }
      addTrack(track){
        if(!(track instanceof MediaStreamTrack))throw TypeError("Expected a track");
        if(!this.tracks.includes(track))this.tracks.push(track);
      }
      removeTrack(track){this.tracks=this.tracks.filter(t=>t!==track);}
      clone(){return new MediaStream(this.tracks.map(t=>t.clone()));}
      get active(){return this.tracks.some(t=>t.readyState==="live");}
      getTracks(){return [...this.tracks];}
      getVideoTracks(){return this.tracks.filter(t=>t.kind==="video");}
      getAudioTracks(){return this.tracks.filter(t=>t.kind==="audio");}
      getTrackById(id){return this.tracks.find(t=>t.id===id)||null;}
    }
    // A processor and recorder may consume the same track concurrently.
    const pulls = new WeakMap();
    function pullFrame(track) {
      const source=sources.get(track);
      if(!pulls.has(source)){
        const pull=(source.frames?source.frames.read():send("video",{method:track.kind==="audio"?"audio":"frame",streamId:track.key}))
          .finally(()=>pulls.delete(source));
        pulls.set(source,pull);
      }
      return pulls.get(source).then(frame=>{
        if(track.kind==="audio")return track.enabled?frame:{...frame,pcm:btoa("\0".repeat(atob(frame.pcm).length))};
        track.settings.width=frame.width;track.settings.height=frame.height;
        return track.enabled?frame:{...frame,rgba:btoa("\0".repeat(frame.width*frame.height*4))};
      });
    }
    function frameSource(track){
      const group=sources.get(track), queue=[];
      let pending,ended=false;
      const source={
        push(frame){
          if(ended)return;
          if(pending){pending.resolve(frame);pending=null;}
          else {if(queue.length>=(track.kind==="video"?3:25))queue.shift();queue.push(frame);}
        },
        read(){
          if(ended)return Promise.reject(Error("Audio track ended"));
          return queue.length?Promise.resolve(queue.shift()):new Promise((resolve,reject)=>{pending={resolve,reject};});
        },
        end(){
          ended=true;queue.length=0;
          for(const track of group){track.readyState="ended";track.dispatchEvent(new Event("ended"));}
          pending?.reject(Error("Audio track ended"));pending=null;
        }
      };
      group.frames=source;
      return source;
    }
    class MediaStreamTrackGenerator extends MediaStreamTrack {
      constructor(init){
        const kind=init?.kind??init;
        if(!["audio","video"].includes(kind))throw TypeError("Expected audio or video");
        super("generated-"+(++serial),{frameRate:10},{},kind);
        this.label="Generated "+kind;
        const source=frameSource(this);
        this.writable=new WritableStream({
          write(frame){
            if(kind==="video"){
              if(!(frame instanceof VideoFrame)||frame.data==null)throw TypeError("Expected a video frame");
              source.push({timestamp:frame.timestamp,width:frame.codedWidth,height:frame.codedHeight,rgba:btoa(frame.data)});
              frame.close();return;
            }
            if(!(frame instanceof AudioData)||!frame.samples||frame.numberOfFrames%960!==0)
              throw TypeError("Expected multiples of 20 ms");
            const view=new Uint8Array(frame.samples.buffer);
            let raw="";
            for(let i=0;i<view.length;i+=4096)raw+=String.fromCharCode(...view.subarray(i,i+4096));
            source.push({timestamp:frame.timestamp,pcm:btoa(raw)});frame.close();
          },close:source.end,abort:source.end
        });
      }
    }
    peerMedia.pull=pullFrame;
    peerMedia.remote=kind=>{
      const track=new MediaStreamTrack("remote-"+(++serial),{frameRate:10},{},kind);
      track.label="Remote "+kind;
      return {track,stream:new MediaStream([track]),source:frameSource(track)};
    };
    class MediaStreamTrackProcessor {
      constructor({track}) {
        if (!(track instanceof MediaStreamTrack)) throw TypeError("Expected a capture track");
        this.readable=new ReadableStream({async pull(controller){
          if(track.readyState==="ended"){controller.close();return;}
          try {
            const frame=await pullFrame(track);
            if(track.readyState==="ended"){controller.close();return;}
            controller.enqueue(track.kind==="audio"?new AudioData(frame):new VideoFrame(frame));
          } catch(error) {
            if(track.readyState==="ended"){controller.close();return;}
            throw error;
          }
        }});
      }
    }
    class BlobEvent extends Event {
      constructor(type, init) {
        super(type, init);
        this.data = init.data;
        this.timecode = init.timecode || 0;
      }
    }
    class MediaRecorder extends EventTarget {
      static isTypeSupported(type) {
        return type==="" || /^(?:audio\/webm(?:\s*;\s*codecs\s*=\s*"?opus"?)?|video\/webm(?:\s*;\s*codecs\s*=\s*"?av1(?:,\s*opus)?"?)?)$/i.test(type);
      }
      constructor(stream,options={}) {
        super();
        if(!(stream instanceof MediaStream))throw TypeError("Expected a capture stream");
        this.video=stream.getVideoTracks()[0];this.audio=stream.getAudioTracks()[0];
        const mime=options.mimeType||"";
        if(!MediaRecorder.isTypeSupported(mime)||(mime&&/^video/i.test(mime)!==!!this.video)||
           (/opus/i.test(mime)&&!this.audio))throw new DOMException("Incompatible WebM format","NotSupportedError");
        this.stream=stream;
        this.mimeType=this.video?"video/webm;codecs=av1"+(this.audio?",opus":""):"audio/webm;codecs=opus";
        this.state="inactive";this.audioBitsPerSecond=this.audio?64000:0;
        this.onstart=this.onstop=this.ondataavailable=this.onpause=this.onresume=this.onerror=null;
        for(const track of stream.getTracks()){
          const check=()=>{
            if(!stream.active)this.stop();
            else if(track===this.video&&this.state==="recording"&&this.run.first&&this.audio?.readyState==="live"){
              this.captureAudio(this.run);
            }
          };
          track.addEventListener("ended",check);
          track.addEventListener("inactive",check);
        }
      }
      start(timeslice) {
        if (this.state !== "inactive") throw new DOMException("Already recording", "InvalidStateError");
        if (!this.stream.active) throw new DOMException("Stream ended", "NotSupportedError");
        const run = this.run = {id:++serial,parts:[], bytes:0, first:true, pausedUs:0, offset:0, time:0, slice:timeslice ?? Infinity};
        this.state = "recording";
        Promise.resolve().then(() => this.dispatchEvent(new Event("start")));
        this.begin(run);
      }
      begin(run){
        if(this.video?.readyState==="live")this.capture(run);
        if(this.audio?.readyState==="live"&&(this.video?.readyState!=="live"||!run.first))this.captureAudio(run);
      }
      append(run,encoded){
        const raw=atob(encoded),bytes=new Uint8Array(raw.length);
        for(let i=0;i<raw.length;i++)bytes[i]=raw.charCodeAt(i);
        run.parts.push(bytes);
        run.bytes+=bytes.length;
        if(run.time-run.offset>=run.slice||run.bytes>=4*1024*1024)this.requestData();
      }
      async captureAudio(run){
        try{
          while(this.run===run&&this.state==="recording"&&this.audio.readyState==="live"){
            const frame=await pullFrame(this.audio);
            if(this.run!==run||this.state!=="recording"||this.audio.readyState!=="live")return;
            if(run.audioStart===undefined)run.audioStart=frame.timestamp;
            const time=Math.max(0,Math.round((frame.timestamp-run.audioStart-run.pausedUs)/1000));
            const encoded=call("video",{method:"encodeAudio",recorder:run.id,streamId:this.audio.key,pcm:frame.pcm,
              first:!run.hasAudio,audioOnly:run.first,time});
            run.hasAudio=true;run.time=Math.max(time,run.time);
            this.append(run,encoded);
          }
        }catch(error){
          if(this.run!==run||this.audio.readyState==="ended")return;
          this.dispatchEvent(Object.assign(new Event("error"),{error}));this.stop();
        }
      }
      async capture(run) {
        const track = this.video;
        try {
          while (this.run === run && this.state === "recording" && track.readyState==="live") {
            const frame = await pullFrame(track);
            if (this.run !== run || this.state !== "recording" || track.readyState!=="live") return;
            if (run.first) {
              run.width = frame.width;
              run.height = frame.height;
              run.start = frame.timestamp;
            }
            run.time = Math.max(run.time, Math.round((frame.timestamp - run.start - run.pausedUs)/1000));
            const encoded = call("encodeVideo", {...frame, first:run.first, time:run.time,audio:!!this.audio,
              outputWidth:run.width, outputHeight:run.height});
            const startAudio=run.first && this.audio;
            run.first = false;
            this.append(run,encoded);
            if(startAudio)this.captureAudio(run);
          }
        } catch (error) {
          if (this.run !== run || track.readyState==="ended") return;
          if (this.stream.active) this.dispatchEvent(Object.assign(new Event("error"), {error}));
        }
        if (this.run === run && this.state !== "paused") this.stop();
      }
      checkActive() {
        if (this.state === "inactive") throw new DOMException("No recording", "InvalidStateError");
      }
      pause() {
        this.checkActive();
        if (this.state === "paused") return;
        this.state = "paused";
        this.run.pausedAt = Date.now();
        Promise.resolve().then(() => this.dispatchEvent(new Event("pause")));
      }
      resume() {
        this.checkActive();
        if (this.state === "recording") return;
        this.state = "recording";
        const run = this.run = {...this.run};
        if (!run.first || run.hasAudio) run.pausedUs += Math.max(0, Date.now()-run.pausedAt)*1000;
        Promise.resolve().then(() => this.dispatchEvent(new Event("resume")));
        this.begin(run);
      }
      requestData() {
        this.checkActive();
        const run = this.run;
        const event = new BlobEvent("dataavailable", {
          data:new Blob(run.parts, {type:this.mimeType}), timecode:run.offset
        });
        run.parts = [];
        run.bytes = 0;
        run.offset = run.time;
        Promise.resolve().then(() => this.dispatchEvent(event));
      }
      stop() {
        if (this.state === "inactive") return;
        this.requestData();
        if(this.run.hasAudio){
          try{call("video",{method:"releaseAudio",recorder:this.run.id,streamId:this.audio.key});}catch(_){}
        }
        this.state = "inactive";
        this.run = null;
        Promise.resolve().then(() => this.dispatchEvent(new Event("stop")));
      }
    }
    Object.assign(globalThis,{MediaStream,MediaStreamTrack,MediaStreamTrackProcessor,MediaStreamTrackGenerator,VideoFrame,AudioData});
    if(config.video)Object.assign(globalThis,{MediaRecorder,BlobEvent});
    async function consume(streamId,constraints={},audio=false,video=true) {
      const info=await api("video",{method:"consume",streamId,audio,video,...videoBounds(constraints)});
      const tracks=[];
      if(video)tracks.push(new MediaStreamTrack(streamId,info,constraints,"video"));
      if(audio)tracks.push(new MediaStreamTrack(streamId,info,{},"audio"));
      const stream=new MediaStream(tracks);
      streams.set(info.tab,tracks.map(t=>sources.get(t)));
      return stream;
    }
    if(config.video)navigator.mediaDevices = {async getUserMedia(options){
      const video=options.video?.mandatory,audio=options.audio?.mandatory;
      const request=video||audio;
      if(!request || !["desktop","tab"].includes(request.chromeMediaSource) ||
         (audio && video && audio.chromeMediaSourceId!==video.chromeMediaSourceId))throw Error("Expected one capture source");
      return consume(request.chromeMediaSourceId,video||{},!!options.audio,!!options.video);
    }};
    statusChanged.addListener(info=>{
      if(info.status!=="stopped")return;
      const stream=streams.get(info.tabId);
      streams.delete(info.tabId);
      for(const group of stream||[])for(const track of group){
        if(track.readyState==="ended")continue;
        track.readyState="ended";
        track.dispatchEvent(new Event("ended"));
      }
    });
    if (config.desktopCapture) {
      let chooser = 0;
      chrome.desktopCapture = {
        chooseDesktopMedia(sources, ...args) {
          const callback = args.pop();
          if (typeof callback !== "function") throw TypeError("Expected chooser callback");
          const request = ++chooser;
          const targetTab = args.find(arg => arg && "id" in arg);
          send("chooseMedia", {request, sources, targetTab}).then(
            key => callback(key, {canRequestAudioTrack:!!key && call("video",{method:"canAudio",streamId:key})}),
            () => callback("", {canRequestAudioTrack:false})
          );
          return request;
        },
        cancelChooseDesktopMedia(request) { call("chooseMedia", {cancel:true, request}); }
      };
      navigator.mediaDevices.getDisplayMedia = async (options = {}) => {
        if (options.video === false) {
          throw new DOMException("Expected a video-only source", "NotSupportedError");
        }
        const surface = options.video?.displaySurface;
        const sources = surface === "monitor" ? ["screen"] : surface === "window" ? ["window"]
          : surface === "browser" ? ["tab"] : ["tab","window","screen"];
        if(options.audio)sources.push("audio");
        const key = await send("chooseMedia", {request:++chooser, sources});
        if (!key) throw new DOMException("Sharing cancelled", "NotAllowedError");
        return consume(key, typeof options.video === "object" ? options.video : {},
          !!options.audio && call("video",{method:"canAudio",streamId:key}));
      };
    }
    if(config.tabCapture)chrome.tabCapture={
      onStatusChanged:statusChanged,
      getCapturedTabs:cb=>api("video",{method:"list"},cb),
      getMediaStreamId:(options,cb)=>typeof options==="function"?api("video",{method:"reserve"},options):api("video",{...options,method:"reserve"},cb),
      capture:(options,cb)=>result((async()=>{
        if(!options.video&&!options.audio)throw Error("Request audio or video");
        const key=await api("video",{method:"reserve"});
        return consume(key,options.videoConstraints?.mandatory,!!options.audio,!!options.video);
      })(),cb)
    };
  }
  if (config.privileged) {
    const has = permission => (manifest.permissions || []).includes(permission) ||
      (["sessions","contextMenus","cookies","management","notifications","browsingData","pageCapture","contentSettings"].includes(permission) &&
       (manifest.optional_permissions || []).includes(permission));
    runtime.getPackageDirectoryEntry = cb => result(Promise.resolve().then(() => {
      const filesystem={name:config.id};
      function entry(path,dir) {
        const names=path.split("/");
        const name=names.pop();
        const parent=names.join("/");
        const item={filesystem, name, fullPath:"/"+path, isDirectory:dir, isFile:!dir,
          toURL:()=>origin+path.split("/").map(encodeURIComponent).join("/")+(dir && path?"/":""),
          getParent(success,error){Promise.resolve().then(()=>entry(parent,true)).then(success,error);}
        };
        if (!dir) {
          item.file=(success,error)=>Promise.resolve().then(()=>{
            const reply=call("resource",{path,binary:true});
            const raw=atob(reply.body),bytes=new Uint8Array(raw.length);
            for(let i=0;i<bytes.length;i++) bytes[i]=raw.charCodeAt(i);
            return new File([bytes],name,{type:reply.headers["content-type"]});
          }).then(success,error);
          return item;
        }
        item.createReader=()=>{
          let entries;
          return {readEntries(success,error){
            Promise.resolve().then(()=>{
              if (!entries) entries=Object.entries(call("packageDirectory",{path}));
              return entries.splice(0,100).map(([key,isDir])=>entry(path?path+"/"+key:key,isDir));
            }).then(success,error);
          }};
        };
        for(const method of ["getFile","getDirectory"]) {
          item[method]=(input,opts,success,error)=>{
            if(typeof opts==="function"){error=success;success=opts;opts={};}
            Promise.resolve().then(()=>{
              if(opts && opts.create)throw new DOMException("Read-only package","NoModificationAllowedError");
              const target=String(input);
              const segments=target.startsWith("/")||!path?[]:path.split("/");
              for(const part of target.split("/")){
                if(!part || part===".")continue;
                if(part===".."){
                  if(!segments.length)throw new DOMException("Outside package","SecurityError");
                  segments.pop();
                }else segments.push(part);
              }
              const key=segments.pop();
              const files=call("packageDirectory",{path:segments.join("/")});
              if(key!==undefined && !Object.prototype.hasOwnProperty.call(files,key))throw new DOMException("Missing entry","NotFoundError");
              const isDir=key===undefined || files[key];
              if(isDir!==(method==="getDirectory"))throw new DOMException("Wrong entry type","TypeMismatchError");
              return entry(key===undefined?"":[...segments,key].join("/"),isDir);
            }).then(success,error);
          };
        }
        return item;
      }
      filesystem.root=entry("",true);
      return filesystem.root;
    }),cb);
    runtime.getContexts = (filter, cb) => api("contexts", filter || {}, cb);
    chrome.management = {getSelf:cb=>api("management",{method:"getSelf"},cb)};
    if (has("management")) {
      chrome.management.getAll = cb=>api("management",{method:"getAll"},cb);
      chrome.management.get = (id,cb)=>api("management",{method:"get",id},cb);
    }
    if (has("tabGroups")) {
      chrome.tabGroups = {
        TAB_GROUP_ID_NONE:-1, onCreated:event(), onRemoved:event(), onUpdated:event(), onMoved:event(),
        get:(id,cb)=>api("groupGet",{id},cb),
        query:(args,cb)=>api("groupQuery",args,cb),
        update:(id,info,cb)=>send("groupUpdate",{...info,id},cb),
        move:(id,info,cb)=>send("groupMove",{...info,id},cb)
      };
    }
    if (has("pageCapture")) {
      chrome.pageCapture = {saveAsMHTML: (details,cb)=>result(send("pageCapture",details)
        .then(data=>new Blob([data],{type:"multipart/related"})),cb)};
    }
    if (has("browsingData")) {
      chrome.browsingData = {
        remove: (options, data, cb) => api("browsingData", {options,data}, cb)
      };
      for (const kind of ["Cache","Cookies","History"]) {
        chrome.browsingData["remove"+kind] = (options,cb) =>
          chrome.browsingData.remove(options,{[kind.toLowerCase()]:true},cb);
      }
    }
    if(has("topSites"))chrome.topSites={get:cb=>api("topSites",{},cb)};
    if(has("readingList")){
      chrome.readingList={onEntryAdded:event(),onEntryUpdated:event(),onEntryRemoved:event()};
      for(const method of ["query","addEntry","updateEntry","removeEntry"]){
        chrome.readingList[method]=(details,cb)=>api("readingList",{method,details},cb);
      }
    }
    if (has("history")) {
      chrome.history = {onVisited:event(), onVisitRemoved:event(),
        deleteAll: cb => api("history", {method:"deleteAll"}, cb)};
      for (const method of ["search","getVisits","addUrl","deleteUrl","deleteRange"]) {
        chrome.history[method] = (details, cb) => api("history", {method, details}, cb);
      }
    }
    if(has("contentSettings")){
      chrome.contentSettings={};
      for(const kind of ["javascript","images","sound"]){
        const area=chrome.contentSettings[kind]={};
        for(const method of ["get","set","clear"])
          area[method]=(details,cb)=>api("contentSetting",{kind,method,details},cb);
      }
    }
    if (has("privacy")) {
      chrome.privacy={network:{},websites:{}};
      for(const key of ["doNotTrackEnabled","referrersEnabled","webRTCIPHandlingPolicy","networkPredictionEnabled","hyperlinkAuditingEnabled"]){
        const group=key==="webRTCIPHandlingPolicy"||key==="networkPredictionEnabled"?"network":"websites";
        const setting=chrome.privacy[group][key]={onChange:event()};
        for(const method of ["get","set","clear"])setting[method]=(options,cb)=>api("privacy",{...options,key,method},cb);
      }
    }
    if (has("proxy")) {
      const settings = {onChange:event()};
      for (const method of ["get","set","clear"]) {
        settings[method] = (options, cb) => api("proxy", {...options, method}, cb);
      }
      const fetchScript=globalThis.fetch;
      settings.set=(options,cb)=>result((async()=>{
        const pac=options.value?.pacScript;
        let source;
        if(options.value?.mode==="pac_script"&&pac?.url!==undefined){
          if(pac.data!==undefined||!/^https?:\/\//i.test(pac.url))throw Error("Expected a single HTTP(S) PAC URL");
          const response=await fetchScript(pac.url,{credentials:"omit",redirect:"error"});
          if(!response.ok)throw Error("PAC download failed");
          source=await response.text();
        }
        return call("proxy",{...options,method:"set",source});
      })(),cb);
      chrome.proxy = {settings,onProxyError:event()};
    }
    if (has("notifications")) {
      chrome.notifications = {
        onClicked:event(), onButtonClicked:event(), onClosed:event(),
        getPermissionLevel: cb => api("noticePermission", {}, cb),
        getAll: cb => api("notification", {method:"getAll"}, cb),
        clear: (id, cb) => api("notification", {method:"clear", id}, cb),
        create(id, options, cb) {
          if (typeof id !== "string") { cb = options; options = id; id = ""; }
          return api("notification", {method:"create", id, options}, cb);
        },
        update: (id, options, cb) => api("notification", {method:"update", id, options}, cb)
      };
    }
    if (has("sidePanel")) {
      chrome.sidePanel = {onOpened:event(), onClosed:event()};
      for (const method of ["getOptions", "setOptions", "getPanelBehavior", "setPanelBehavior", "open", "close"]) {
        chrome.sidePanel[method] = (options, cb) => typeof options === "function"
          ? api("side", {method}, options) : api("side", {...options, method}, cb);
      }
    }
    if (has("offscreen")) {
      chrome.offscreen = {
        Reason: {WEB_RTC:"WEB_RTC",AUDIO_PLAYBACK:"AUDIO_PLAYBACK",USER_MEDIA:"USER_MEDIA",DISPLAY_MEDIA:"DISPLAY_MEDIA",BLOBS:"BLOBS",WORKERS:"WORKERS",DOM_PARSER:"DOM_PARSER", DOM_SCRAPING:"DOM_SCRAPING", LOCAL_STORAGE:"LOCAL_STORAGE", TESTING:"TESTING"},
        createDocument: options => send("offscreen", {...options, method:"createDocument"}),
        hasDocument: () => api("offscreen", {method:"hasDocument"}),
        closeDocument: () => send("offscreen", {method:"closeDocument"})
      };
    }
    if (has("debugger")) {
      chrome.debugger = {
        onEvent:event(), onDetach:event(),
        attach:(target,version,cb)=>api("debugger",{op:"attach",target,version},cb),
        detach:(target,cb)=>api("debugger",{op:"detach",target},cb),
        getTargets:cb=>api("debugger",{op:"targets"},cb),
        sendCommand(target,method,params,cb) {
          if (typeof params === "function") { cb=params; params={}; }
          // A null reply reserves the token for the owning tab thread.
          const token=++next;
          return result(new Promise((resolve,reject)=>{
            const reply=call("debugger",{op:"command",target,method,params,token});
            if(reply===null)pending.set(token,{resolve,reject});
            else resolve(reply);
          }),cb);
        }
      };
    }
    if (config.inspectedTab != null) {
      const panels = [];
      chrome.devtools = {
        inspectedWindow: {
          tabId: config.inspectedTab,
          getResources(cb) {
            return result(send("resourceTree", {}).then(({frameTree}) =>
              [frameTree.frame, ...frameTree.resources].map(({url}) => ({
                url,
                getContent(callback) {
                  const data = send("resourceContent", {url}).then(({content, base64Encoded}) =>
                    [content, base64Encoded ? "base64" : ""]);
                  return callback ? result(data, pair => pair ? callback(...pair) : callback()) : data;
                }
              }))), cb);
          },
          reload() { return chrome.tabs.reload(config.inspectedTab); },
          eval(expression, options, cb) {
            if (typeof options === "function") { cb = options; options = undefined; }
            const promise = options && Object.keys(options).length
              ? Promise.reject(new Error("Only the main frame is supported"))
              : send("inspect", {expression});
            if (!cb) return promise;
            promise.then(value => cb(value, undefined),
              error => cb(undefined, {isException:true, value:String(error)}));
          }
        },
        network: {getHAR: cb => result(api("har", {}).then(har => { har.entries.forEach(networkEntry); return har; }), cb), onRequestFinished:event(), onNavigated:event()},
        panels: {
          create(title, icon, path, cb) {
            return result(api("createPanel", {title, path}).then(index => {
              const panel = {onShown:event(), onHidden:event()};
              panels[index] = panel;
              return panel;
            }), cb);
          },
          _visibility(index, visible) {
            const panel = panels[index];
            if (panel) (visible ? panel.onShown : panel.onHidden).emit();
          }
        }
      };
    }
    if (has("contextMenus")) {
      const handlers = new Map();
      chrome.contextMenus = {
        onClicked: event(),
        create(details, cb) {
          const id = details.id ?? ++next;
          const promise = api("menus", {method:"create", id, details});
          result(promise.then(() => { if (details.onclick) handlers.set(id, details.onclick); }), cb);
          return id;
        },
        update(id, details, cb) {
          return result(api("menus", {method:"update", id, details}).then(() => {
            if ("onclick" in details) handlers.set(id, details.onclick);
          }), cb);
        },
        remove: (id, cb) => result(api("menus", {method:"remove", id}).then(() => { handlers.delete(id); }), cb),
        removeAll: cb => result(api("menus", {method:"removeAll"}).then(() => handlers.clear()), cb)
      };
      chrome.contextMenus.onClicked.addListener((info, tab) => {
        const fn = handlers.get(info.menuItemId);
        if (fn) fn(info, tab);
      });
    }
    if (has("webRequest")) {
      chrome.webRequest = {};
      for (const event of ["onAuthRequired", "onBeforeRequest", "onBeforeSendHeaders", "onSendHeaders", "onHeadersReceived", "onResponseStarted", "onCompleted", "onErrorOccurred"]) {
        const keys = new Map();
        chrome.webRequest[event] = {
          addListener(fn, filter, extras = []) {
            if (typeof fn !== "function" || extras.some(v => !["blocking","asyncBlocking","requestHeaders","responseHeaders","requestBody","extraHeaders"].includes(v))) throw new Error("Unsupported request listener options");
            if (keys.has(fn)) return;
            const key = ++nextRequestListener;
            call("requestListener", {event, key, filter, extras, blocking:extras.includes("blocking")||extras.includes("asyncBlocking")});
            keys.set(fn, key);
            requestListeners.set(key, fn);
          },
          removeListener(fn) {
            const key = keys.get(fn);
            if (!key) return;
            call("requestListener", {key, remove:true});
            requestListeners.delete(key);
            keys.delete(fn);
          },
          hasListener: fn => keys.has(fn),
          hasListeners: () => keys.size > 0
        };
      }
    }
    if (has("identity")) {
      chrome.identity = {
        getRedirectURL(path = "") {
          const base = "https://" + config.id + ".chromiumapp.org/";
          return base + String(path).replace(/^\/+/, "");
        }
      };
    }
    if (has("downloads")) {
      chrome.downloads = {onCreated:event(), onChanged:event(), onErased:event()};
      for (const method of ["download", "search", "erase", "pause", "resume", "cancel"]) {
        chrome.downloads[method] = (details, cb) => api("downloads", {method, details}, cb);
      }
    }
    if (has("cookies")) {
      chrome.cookies = {onChanged:event(), getAllCookieStores: cb => api("cookies", {method:"getAllCookieStores"}, cb)};
      for (const method of ["get", "getAll", "set", "remove"]) {
        chrome.cookies[method] = (details, cb) => api("cookies", {method, details}, cb);
      }
    }
    if (has("bookmarks")) {
      chrome.bookmarks = {onCreated:event(), onChanged:event(), onMoved:event(), onRemoved:event(),
        getTree: cb => api("bookmarks", {method:"getTree"}, cb)};
      for (const method of ["get", "getChildren", "getSubTree", "remove", "removeTree"]) {
        chrome.bookmarks[method] = (id, cb) => api("bookmarks", {method, id}, cb);
      }
      for (const method of ["create", "search", "getRecent"]) {
        chrome.bookmarks[method] = (details, cb) => api("bookmarks", {method, details}, cb);
      }
      for (const method of ["move", "update"]) {
        chrome.bookmarks[method] = (id, details, cb) => api("bookmarks", {method, id, details}, cb);
      }
    }
    if (config.native) {
      runtime.connectNative = name => makePort(call("nativeConnect", {name}), name);
      runtime.sendNativeMessage = (name, message, cb) => send("nativeSend", {name, message}, cb);
    }
    if (config.alarms) {
      chrome.alarms = {
        onAlarm: event(),
        create(name, info, cb) {
          if (typeof name !== "string") { cb = info; info = name; name = ""; }
          return api("alarm", {method:"create", name, info}, cb);
        }
      };
      for (const method of ["get", "getAll", "clear", "clearAll"]) {
        chrome.alarms[method] = (name, cb) => {
          if (typeof name === "function") { cb = name; name = ""; }
          const promise = api("alarm", {method, name}).then(value => value ?? undefined);
          return result(promise, cb);
        };
      }
    }
    chrome.permissions = {
      onAdded: event(), onRemoved: event(),
      request: (request, cb) => send("requestPermissions", request, cb),
      remove: (request, cb) => api("removePermissions", request, cb),
      getAll: cb => api("permissions", {}, cb),
      contains: (request, cb) => api("containsPermissions", request, cb)
    };
    if (config.dnr) {
      const dnr = chrome.declarativeNetRequest = {
        DYNAMIC_RULESET_ID:"_dynamic", SESSION_RULESET_ID:"_session",
        MAX_NUMBER_OF_SESSION_RULES:5000, MAX_NUMBER_OF_DYNAMIC_RULES:5000
      };
      if (config.unpacked) {
        dnr.testMatchOutcome = (request,options,cb) =>
          api("testMatchOutcome",{request,options:typeof options==="function"?{}:options||{}},typeof options==="function"?options:cb);
        if (config.dnrFeedback) {
          const matched = event();
          dnr.onRuleMatchedDebug = {...matched,
            addListener(fn) { matched.addListener(fn); call("watchMatchedRules",{enabled:true}); },
            removeListener(fn) { matched.removeListener(fn); if (!matched.hasListeners()) call("watchMatchedRules",{enabled:false}); }
          };
        }
      }
      for (const op of ["getMatchedRules","getEnabledRulesets", "updateEnabledRulesets", "getDisabledRuleIds", "updateStaticRules", "isRegexSupported", "getDynamicRules", "getSessionRules", "updateDynamicRules", "updateSessionRules"]) {
        chrome.declarativeNetRequest[op] = (args, cb) =>
          typeof args === "function" ? api(op, {}, args) : api(op, args || {}, cb);
      }
    }
    function watchMetric(permission) {
      const listeners = event();
      return {
        ...listeners,
        addListener(fn) {
          if (!listeners.hasListeners()) call("systemMetric", {permission,method:"listen",listen:true});
          listeners.addListener(fn);
        },
        removeListener(fn) {
          listeners.removeListener(fn);
          if (!listeners.hasListeners()) call("systemMetric", {permission,method:"listen",listen:false});
        }
      };
    }
    for (const permission of config.metrics) {
      if (permission === "idle") {
        chrome.idle = {
          queryState:(interval,cb)=>api("systemMetric",{permission,method:"get",interval},cb),
          setDetectionInterval:interval=>call("systemMetric",{permission,method:"interval",interval}),
          onStateChanged:watchMetric(permission)
        };
      } else {
        const field = permission.split(".")[1];
        chrome.system ||= {};
        const metric = chrome.system[field] = {
          getInfo:(opts,cb)=>api("systemMetric",{permission,method:"get"},typeof opts==="function"?opts:cb)
        };
        if (field === "display") metric.onDisplayChanged = watchMetric(permission);
        if (field === "storage") {
          metric.getAvailableCapacity=(id,cb)=>api("systemMetric",{permission,method:"capacity",id},cb);
          const attached=event(), detached=event();
          function subscription(events){
            return {...events,
              addListener(fn){
                if(!attached.hasListeners()&&!detached.hasListeners())call("systemMetric",{permission,method:"listen",listen:true});
                events.addListener(fn);
              },
              removeListener(fn){
                events.removeListener(fn);
                if(!attached.hasListeners()&&!detached.hasListeners())call("systemMetric",{permission,method:"listen",listen:false});
              }
            };
          }
          metric.onAttached=subscription(attached);
          metric.onDetached=subscription(detached);
        }
      }
    }
    if (manifest.omnibox?.keyword) chrome.omnibox = {
      onInputStarted:event(), onInputChanged:event(), onInputEntered:event(),
      onInputCancelled:event(), onDeleteSuggestion:event(),
      setDefaultSuggestion:(suggestion, cb)=>api("omnibox", {default:suggestion}, cb)
    };
    chrome.commands = {getAll: cb => api("commands", {}, cb), onCommand: event()};
    runtime.setUninstallURL = (url, cb) => api("setUninstallURL", {url}, cb);
    runtime.openOptionsPage = cb => api("openOptionsPage", {}, cb);
    chrome.action = chrome.browserAction = {
      openPopup: (options, cb) => typeof options === "function"
        ? api("openPopup", {}, options) : api("openPopup", options || {}, cb),
      setPopup: (details, cb) => api("setPopup", details, cb),
      getPopup: (details, cb) => api("getPopup", details, cb),
      onClicked: clicked,
      setBadgeText: (args, cb) => api("badge", args, cb),
      getBadgeText: (args, cb) => api("getBadge", args, cb),
      setTitle: (args, cb) => api("title", args, cb),
      getTitle: (args, cb) => api("getTitle", args, cb)
    };
    chrome.action.setIcon = (details,cb) => {
      const image = i => ({width:i.width,height:i.height,data:Array.from(i.data)});
      const data = details.imageData;
      if (data) details = {...details,imageData:data.data ? image(data)
        : Object.fromEntries(Object.entries(data).map(([size,i])=>[size,image(i)]))};
      return api("setIcon", details, cb);
    };
    for (const method of ["setBadgeBackgroundColor","getBadgeBackgroundColor","setBadgeTextColor","getBadgeTextColor"]) {
      chrome.action[method] = (details,cb) => typeof details === "function"
        ? api(method,{},details) : api(method,details || {},cb);
    }
    for (const method of ["enable", "disable", "isEnabled"]) {
      chrome.action[method] = (tabId, cb) => typeof tabId === "function"
        ? api(method, {}, tabId) : api(method, {tabId}, cb);
    }
    if(has("sessions")){
      chrome.sessions={
        MAX_SESSION_RESULTS:25,onChanged:event(),
        getRecentlyClosed:(filter,cb)=>typeof filter==="function"?api("recentlyClosed",{},filter):api("recentlyClosed",filter||{},cb),
        restore(sessionId,cb){
          if(typeof sessionId==="function"){cb=sessionId;sessionId=undefined}
          return result(send("tabRestore",{sessionId}).then(tab=>({tab,lastModified:Math.floor(Date.now()/1000)})),cb);
        }
      };
    }
    chrome.tabs = {
      detectLanguage:(tabId,cb)=>typeof tabId==="function"?api("tabLanguage",{},tabId):api("tabLanguage",{tabId},cb),
      group: (args,cb)=>send("tabGroup",{...args,tabIds:Array.isArray(args.tabIds)?args.tabIds:[args.tabIds]},cb),
      ungroup: (ids,cb)=>send("tabUngroup",{tabIds:Array.isArray(ids)?ids:[ids]},cb),
      onZoomChange:event(),
      getZoom:(tabId,cb)=>typeof tabId==="function" ? api("getZoom",{},tabId) : api("getZoom",{tabId},cb),
      setZoom(tabId,factor,cb){
        if(typeof factor!=="number"){cb=factor;factor=tabId;tabId=undefined;}
        return send("setZoom",{tabId,factor},cb);
      },
      TAB_ID_NONE:-1, onMoved:event(), onAttached:event(), onDetached:event(), MAX_CAPTURE_VISIBLE_TAB_CALLS_PER_SECOND:2,
      captureVisibleTab(windowId,options,cb){
        if (typeof windowId === "function") {cb=windowId;windowId=undefined;}
        else if (windowId && typeof windowId === "object") {cb=options;options=windowId;windowId=undefined;}
        if(typeof options === "function"){cb=options;options={};}
        return send("capture",{...options,windowId},cb);
      },
      duplicate:(tabId,cb)=>send("tabDuplicate",{tabId},cb),
      move(ids,properties,cb){
        const list=Array.isArray(ids)?ids:[ids];
        return result((async()=>{
          const moved=[];
          for(const [i,tabId] of list.entries()){
            const index=properties.index===-1?-1:properties.index+i;
            await send("tabMove",{...properties,tabId,index});
            moved.push(await api("tab",{tabId}));
          }
          return Array.isArray(ids)?moved:moved[0];
        })(),cb);
      },
      onCreated: created, onRemoved: removed, onActivated: activated, onUpdated: updated,
      create: (properties, cb) => send("tabCreate", properties, cb),
      update(tabId, properties, cb) {
        if (typeof tabId === "object") { cb = properties; properties = tabId; tabId = undefined; }
        return send("tabUpdate", {...properties, tabId}, cb);
      },
      reload(tabId, options, cb) {
        if (typeof tabId !== "number") { cb = options || tabId; tabId = undefined; }
        return send("tabReload", {tabId}, cb || options);
      },
      remove: (ids, cb) => result((async()=>{
        for (const id of Array.isArray(ids) ? ids : [ids]) await send("tabRemove", {ids:[id]});
      })(), cb),
      query: (query, cb) => api("query", query, cb),
      get: (tabId, cb) => api("tab", {tabId}, cb),
      connect: (tabId, info = {}) => makePort(call("tabConnect", {tabId, name:info.name, frameId:info.frameId,documentId:info.documentId}), info.name),
      sendMessage: (tabId, message, options, cb) => send("tabMessage", {tabId,message,frameId:options?.frameId,documentId:options?.documentId}, cb || options)
    };
    if (manifest.manifest_version === 2) chrome.tabs.sendRequest = chrome.tabs.sendMessage;
    for (const [method, op] of [["goBack","tabBack"], ["goForward","tabForward"]]) {
      chrome.tabs[method] = (tabId, cb) => typeof tabId === "function"
        ? send(op, {}, tabId) : send(op, {tabId}, cb);
    }
    function readWindow(id, info, cb, all = false, lastFocused = false) {
      if (typeof info === "function") { cb = info; info = {}; }
      return api("windowRead", {...info, id, all, lastFocused}, cb);
    }
    chrome.windows = {
      WINDOW_ID_CURRENT: -2, WINDOW_ID_NONE: -1,
      onCreated:event(), onRemoved:event(), onFocusChanged:event(), onBoundsChanged:event(),
      get: (id, info, cb) => readWindow(id, info, cb),
      getCurrent: (info, cb) => readWindow(-2, info, cb),
      getLastFocused: (info, cb) => readWindow(-2, info, cb, false, true),
      getAll: (info, cb) => readWindow(-2, info, cb, true),
      create: (info, cb) => typeof info === "function" ? send("windowCreate", {}, info)
        : send("windowCreate", info || {}, cb),
      update: (id, info, cb) => send("windowUpdate", {...info, id}, cb),
      remove: (id, cb) => send("windowRemove", {id}, cb)
    };
    if (config.navigation || (manifest.optional_permissions || []).includes("webNavigation")) {
      function filteredNavigation() {
        const listeners = new Map();
        function matches(rule, url) {
          const values = {host:url.hostname, path:url.pathname, query:url.search.slice(1),
            url:url.href.split("#")[0], originAndPath:url.origin+url.pathname};
          return Object.entries(rule).every(([key,want])=>{
            if (key === "schemes") return want.includes(url.protocol.slice(0,-1));
            if (key === "ports") {
              const port=Number(url.port || (url.protocol === "https:" ? 443 : 80));
              return want.some(p=>Array.isArray(p) ? port>=p[0] && port<=p[1] : port===p);
            }
            const parts=/^(host|path|query|url|originAndPath)(Contains|Equals|Prefix|Suffix|Matches)$/.exec(key);
            if (!parts) return false;
            const actual=values[parts[1]];
            switch(parts[2]){
              case "Contains":return actual.includes(want);
              case "Equals":return actual===want;
              case "Prefix":return actual.startsWith(want);
              case "Suffix":return actual.endsWith(want);
              case "Matches":return new RegExp(want).test(actual);
            }
          });
        }
        return {
          addListener(fn,filter){listeners.set(fn,filter && filter.url);},
          removeListener(fn){listeners.delete(fn);},
          hasListener:fn=>listeners.has(fn),hasListeners:()=>listeners.size>0,
          emit(details){
            const url=new URL(details.url);
            for(const [fn,rules] of listeners) if(!rules||rules.some(r=>matches(r,url))) fn(details);
          }
        };
      }
      chrome.webNavigation = {
        onBeforeNavigate: filteredNavigation(), onCommitted: filteredNavigation(),
        onCompleted: filteredNavigation(), onErrorOccurred: filteredNavigation(),
        onDOMContentLoaded:filteredNavigation(), onReferenceFragmentUpdated:filteredNavigation(), onHistoryStateUpdated:filteredNavigation(),
        getAllFrames: (details, cb) => api("frames", details, cb),
        getFrame: (details, cb) => result(api("frames", details).then(frames =>
          frames.find(f => details.documentId ? f.documentId === details.documentId : f.frameId === details.frameId) || null), cb)
      };
    }
    if (config.userScripts) {
      runtime.onUserScriptMessage=event();
      runtime.onUserScriptConnect=event();
      chrome.userScripts = {execute:(options,cb)=>execute("executeUserScript",options,cb)};
      for (const op of ["register", "update", "unregister", "getScripts","configureWorld","getWorldConfigurations","resetWorldConfiguration"]) {
        chrome.userScripts[op] = (args, cb) => typeof args === "function"
          ? api("userScripts." + op, {}, args) : api("userScripts." + op, op === "resetWorldConfiguration" ? {worldId:args} : args || {}, cb);
      }
    }
    if (config.scripting) {
      chrome.scripting = {};
      for (const op of ["registerContentScripts", "updateContentScripts", "getRegisteredContentScripts", "unregisterContentScripts"]) {
        chrome.scripting[op] = (args, cb) =>
          typeof args === "function" ? api(op, {}, args) : api(op, args || {}, cb);
      }
      for (const op of ["insertCSS", "removeCSS", "executeScript"]) {
        chrome.scripting[op] = (options, cb) => execute(op,options,cb);
      }
    }
  }
  function execute(op, options, cb) {
    const args = {...options, tabId: options.target.tabId};
    if (options.func) args.func = Function.prototype.toString.call(options.func);
    const target = options.target;
    return result(Promise.resolve().then(async () => {
      if ([target.allFrames, target.frameIds, target.documentIds].filter(Boolean).length > 1)
        throw Error("Conflicting frame targets");
      const allowed = call("injectionFrames", {tabId:args.tabId});
      const ids = target.documentIds || target.frameIds || [0];
      if (!Array.isArray(ids) || !ids.length) throw Error("Missing injection target");
      const frames = target.allFrames ? allowed : [...new Set(ids)].map(id =>
        allowed.find(f => target.documentIds ? f.documentId === id : f.frameId === id));
      if (frames.some(f => !f)) throw Error("Unknown frame or missing host permission");
      const values = await Promise.all(frames.map(f => send(op, {...args, ...f})));
      if (op === "executeScript" || op === "executeUserScript")
        return values.map(([entry], i) => ({...entry, documentId:frames[i].documentId}));
    }), cb);
  }
  const styles = new Map();
  function inject(args) {
    if (args.op === "executeScript") {
      const value = args.func ? (0, eval)("(" + args.func + ")")(...(args.args || []))
        : args.sources.map(src => (0, eval)(src)).pop();
      return Promise.resolve(value).then(result => [{frameId: args.frameId || 0, result}]);
    }
    for (const css of args.sources) {
      if (styles.has(css)) { styles.get(css).remove(); styles.delete(css); }
      if (args.op === "insertCSS") {
        const style = document.createElement("style");
        style.setAttribute("data-lucid-injected-css", "");
        style.textContent = css;
        (document.head || document.documentElement).appendChild(style);
        styles.set(css, style);
      }
    }
  }
  globalThis.__extensionEvent = function (json) {
    const e = JSON.parse(json);
    switch (e.type) {
      case "rtc":
        if(e.data.kind==="failed"){
          for(const [token,item] of pending)if(item.peer===e.peer){
            pending.delete(token);item.reject(Error(e.data.error||"Peer failed"));
          }
        }
        return handlePeer(e);
      case "connect": {
        const port = makePort(e.request, e.name, e.sender);
        const listener = e.userScript ? runtime.onUserScriptConnect : e.external ? runtime.onConnectExternal : runtime.onConnect;
        if (!listener.hasListeners()) return port.disconnect();
        return listener.emit(port);
      }
      case "post": {
        const port = ports.get(e.port);
        if (port) port.onMessage.emit(e.message, port);
        return;
      }
      case "disconnect": {
        const port = ports.get(e.port);
        if (port) { ports.delete(e.port); port.onDisconnect.emit(port); }
        return;
      }
      case "webRequest": {
        const fn = requestListeners.get(e.key);
        let answered=false;
        const answer=decision=>{
          if(answered||e.token==null)return;
          answered=true;
          call("decideRequest",{token:e.token,cancel:decision?.cancel===true,
            requestHeaders:e.details.requestHeaders?decision?.requestHeaders:undefined,
            responseHeaders:e.details.responseHeaders?decision?.responseHeaders:undefined,
            authCredentials:e.details.isProxy?decision?.authCredentials:undefined});
        };
        try {
          if (fn) {
            if (e.details.requestBody) {
              const chunk = e.details.requestBody.raw[0];
              chunk.bytes = new TextEncoder().encode(chunk.bytes).buffer;
            }
            if(e.asyncBlocking){fn(e.details,answer);return;}
            answer(fn(e.details));
          } else answer();
        } catch(error){answer();throw error;}
        return;
      }
      case "readingList": return chrome.readingList[e.event].emit(e.item);
      case "history": return chrome.history[e.event].emit(e.item);
      case "privacy": return (chrome.privacy.network[e.key]||chrome.privacy.websites[e.key]).onChange.emit(e.details);
      case "proxyError": return chrome.proxy.onProxyError.emit(e.details);
      case "proxy": return chrome.proxy.settings.onChange.emit(e.details);
      case "notice": return chrome.notifications[e.event].emit(...e.args);
      case "side": return chrome.sidePanel[e.event].emit(e.details);
      case "menu": return chrome.contextMenus.onClicked.emit(e.info, e.tab);
      case "debugger": return e.reason ? chrome.debugger.onDetach.emit(e.target,e.reason)
        : chrome.debugger.onEvent.emit(e.target,e.method,e.params);
      case "tools": return chrome.devtools.network[e.event].emit(e.event === "onRequestFinished" ? networkEntry(e.value) : e.value);
      case "panel": return chrome.devtools.panels._visibility(e.index, e.visible);
      case "downloads": return chrome.downloads[e.event].emit(e.item);
      case "bookmarks": return chrome.bookmarks[e.event].emit(...e.args);
      case "cookieChange": return chrome.cookies.onChanged.emit(e.details);
      case "permissionsAdded": return chrome.permissions.onAdded.emit(e.details);
      case "permissionsRemoved": return chrome.permissions.onRemoved.emit(e.details);
      case "ruleMatched": return chrome.declarativeNetRequest?.onRuleMatchedDebug?.emit(e.info);
      case "installed": return installed.emit(e.details);
      case "alarm": return chrome.alarms.onAlarm.emit(e.alarm);
      case "suspend": return runtime.onSuspend.emit();
      case "suspendCanceled": return runtime.onSuspendCanceled.emit();
      case "startup": return startup.emit();
      case "navigation": return chrome.webNavigation[e.event].emit(e.details);
      case "idle": return chrome.idle.onStateChanged.emit(e.state);
      case "storageDevice": return e.attached ? chrome.system.storage.onAttached.emit(e.disk) : chrome.system.storage.onDetached.emit(e.disk.id);
      case "displayChanged": return chrome.system.display.onDisplayChanged.emit();
      case "omnibox": {
        const event = chrome.omnibox[e.event];
        if (e.event === "onInputChanged") return event.emit(e.text, results =>
          call("omnibox", {request:e.request, results}));
        if (e.event === "onInputEntered") return event.emit(e.text, "currentTab");
        if (e.event === "onDeleteSuggestion") return event.emit(e.text);
        return event.emit();
      }
      case "command": return chrome.commands.onCommand.emit(e.name, e.tab);
      case "action": return clicked.emit(e.tab);
      case "attached": return chrome.tabs.onAttached.emit(e.tabId,e.details);
      case "detached": return chrome.tabs.onDetached.emit(e.tabId,e.details);
      case "moved": return chrome.tabs.onMoved.emit(e.tabId,e.details);
      case "sessionChanged": return chrome.sessions.onChanged.emit();
      case "created": return created.emit(e.tab);
      case "windowCreated": return chrome.windows.onCreated.emit(e.info);
      case "windowRemoved": return chrome.windows.onRemoved.emit(e.id);
      case "windowFocus": return chrome.windows.onFocusChanged.emit(e.id);
      case "boundsChanged": return chrome.windows.onBoundsChanged.emit(e.info);
      case "removed": return removed.emit(e.tabId, {windowId:e.windowId,isWindowClosing:e.closing});
      case "activated": return activated.emit({tabId:e.tabId,windowId:e.windowId || 1});
      case "group": return chrome.tabGroups[e.event].emit(e.group);
      case "video":return statusChanged.emit(e.details);
      case "zoom": return chrome.tabs.onZoomChange.emit(e.details);
      case "updated": return updated.emit(e.tab.id, e.changes || {status:"complete"}, e.tab);
      case "changes": return changes.emit(e.changes, e.area);
      case "response": {
        const p = pending.get(e.token);
        if (!p) return;
        pending.delete(e.token);
        return e.error ? p.reject(new Error(e.error)) : p.resolve(e.value);
      }
    }
    let sent = false;
    function respond(value, error) {
      if (sent) return;
      sent = true;
      call("respond", {request:e.request, value, error});
    }
    function fail(err) { respond(undefined, String(err)); }
    try {
      if (e.type === "inject") return Promise.resolve(inject(e.args)).then(v => respond(v), fail);
      const answers = (e.userScript ? runtime.onUserScriptMessage : e.external ? runtime.onMessageExternal : messages).emit(e.message, e.sender, value => respond(value));
      let async = false;
      for (const answer of answers) {
        if (answer === true) async = true;
        if (answer && typeof answer.then === "function") {
          async = true;
          answer.then(value => respond(value), fail);
        }
      }
      if (!async) respond(undefined, answers.length ? undefined : "No receiving listener");
    } catch (err) { fail(err); }
  };
})(globalThis.__extensionCall);

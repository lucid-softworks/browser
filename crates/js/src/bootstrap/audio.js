// Only the document owns the native graph. A node number is local to its context.
(function (invoke) {
  "use strict";
  delete globalThis.__audioCommand;
  function call(context, op, data={}) {
    const reply=JSON.parse(invoke(JSON.stringify({...data,context,op})));
    if(reply.error) throw new DOMException(reply.error,"InvalidStateError");
    return reply.value;
  }
  function encode(bytes) {
    let binary="";
    for(let i=0;i<bytes.length;i+=4096) binary+=String.fromCharCode(...bytes.subarray(i,i+4096));
    return btoa(binary);
  }
  class AudioBuffer {
    constructor({length,numberOfChannels=1,sampleRate}) {
      if(!Number.isInteger(length)||length<1||length>1440000||![1,2].includes(numberOfChannels)||
          !(sampleRate>=8000&&sampleRate<=96000)) throw new DOMException("Invalid audio buffer","NotSupportedError");
      this.length=length;
      this.sampleRate=sampleRate;
      this.duration=length/sampleRate;
      this.numberOfChannels=numberOfChannels;
      this.channels=Array.from({length:numberOfChannels},()=>new Float32Array(length));
    }
    getChannelData(i){
      if(!this.channels[i])throw new DOMException("No such channel","IndexSizeError");
      return this.channels[i];
    }
    copyToChannel(data,i,start=0){this.getChannelData(i).set(data.subarray(0,this.length-start),start);}
    copyFromChannel(dest,i,start=0){dest.set(this.getChannelData(i).subarray(start,start+dest.length));}
  }
  class AudioParam {
    constructor(node,name,value){this.node=node;this.name=name;this.defaultValue=this.current=value;}
    get value(){return this.current;}
    set value(v){this.automate("set",v,0);}
    automate(method,value,time){
      this.node.send("param",{name:this.name,value:Number(value),method,time:Number(time)});
      if(method!=="cancel")this.current=Number(value);
      return this;
    }
    setValueAtTime(value,time){return this.automate("at",value,time);}
    linearRampToValueAtTime(value,time){return this.automate("linear",value,time);}
    exponentialRampToValueAtTime(value,time){return this.automate("exponential",value,time);}
    cancelScheduledValues(time){return this.automate("cancel",0,time);}
  }
  class AudioNode extends EventTarget {
    constructor(context,kind){
      super();
      this.context=context;
      this.id=kind==="destination"?0:call(context.id,"create",{kind});
      this.numberOfInputs=kind==="gain"||kind==="destination"?1:0;
      this.numberOfOutputs=kind==="destination"?0:1;
    }
    send(op,data){return call(this.context.id,op,{...data,id:this.id});}
    connect(dest){
      if(dest.context!==this.context)throw new DOMException("Different context","InvalidAccessError");
      this.send("connect",{target:dest.id});
      return dest;
    }
    disconnect(dest){
      if(dest && dest.context!==this.context)throw new DOMException("Different context","InvalidAccessError");
      this.send("disconnect",{target:dest?.id});
    }
  }
  class AudioScheduledSourceNode extends AudioNode {
    start(time=0){this.send("start",{time});}
    stop(time=0){this.send("stop",{time});}
  }
  class OscillatorNode extends AudioScheduledSourceNode {
    constructor(c,options={}){
      super(c,"oscillator");
      this.frequency=new AudioParam(this,"frequency",440);
      this.detune=new AudioParam(this,"detune",0);
      this.type=options.type||"sine";
      if(options.frequency!==undefined)this.frequency.value=options.frequency;
      if(options.detune!==undefined)this.detune.value=options.detune;
    }
    get type(){return this.wave;}
    set type(value){this.send("type",{value});this.wave=value;}
  }
  class ConstantSourceNode extends AudioScheduledSourceNode {
    constructor(c,options={}){super(c,"constant");this.offset=new AudioParam(this,"offset",1);
      if(options.offset!==undefined)this.offset.value=options.offset;}
  }
  class GainNode extends AudioNode {
    constructor(c,options={}){super(c,"gain");this.gain=new AudioParam(this,"gain",1);
      if(options.gain!==undefined)this.gain.value=options.gain;}
  }
  class AudioBufferSourceNode extends AudioScheduledSourceNode {
    constructor(c,options={}){
      super(c,"buffer");this.buffer=options.buffer||null;this.loop=!!options.loop;
      this.playbackRate=new AudioParam(this,"playbackRate",1);
      this.detune=new AudioParam(this,"detune",0);
      if(options.playbackRate!==undefined)this.playbackRate.value=options.playbackRate;
    }
    start(time=0,offset=0,duration){
      const b=this.buffer||new AudioBuffer({length:1,sampleRate:this.context.sampleRate});
      this.send("start",{time,offset,duration,loop:this.loop,length:b.length,rate:b.sampleRate,
        channels:b.channels.map(c=>encode(new Uint8Array(c.buffer)))});
    }
  }
  class AudioContext extends EventTarget {
    constructor(options={}){
      super();
      if(options.sampleRate!==undefined && options.sampleRate!==48000)
        throw new DOMException("Expected 48000 Hz","NotSupportedError");
      this.id=call(0,"open",{silent:options.sinkId?.type==="none"});this.state="suspended";this.sampleRate=48000;
      this.onstatechange=null;
      Promise.resolve().then(()=>{
        this.state="running";
        this.dispatchEvent(new Event("statechange"));
      });
      this.destination=new AudioNode(this,"destination");
    }
    get currentTime(){return this.state==="closed"?this.finalTime:call(this.id,"time");}
    async change(op,state){
      // Queue changes in invocation order so state remains stable on the caller's stack.
      await Promise.resolve();
      if(this.state==="closed") throw new DOMException("Context closed","InvalidStateError");
      if(this.state===state)return;
      if(op==="close")this.finalTime=this.currentTime;
      call(this.id,op);this.state=state;this.dispatchEvent(new Event("statechange"));
    }
    close(){return this.change("close","closed");}
    suspend(){return this.change("suspend","suspended");}
    resume(){return this.change("resume","running");}
    createOscillator(){return new OscillatorNode(this);}
    createConstantSource(){return new ConstantSourceNode(this);}
    createGain(){return new GainNode(this);}
    createBufferSource(){return new AudioBufferSourceNode(this);}
    createBuffer(numberOfChannels,length,sampleRate){return new AudioBuffer({numberOfChannels,length,sampleRate});}
    decodeAudioData(input,success,failure){
      const promise=Promise.resolve().then(()=>{
        if(input.byteLength>524288)throw new DOMException("Audio file too large","EncodingError");
        const decoded=call(this.id,"decode",{data:encode(new Uint8Array(input))});
        const buffer=this.createBuffer(decoded.channels.length,decoded.length,this.sampleRate);
        decoded.channels.forEach((data,i)=>{
          const bytes=new Uint8Array(buffer.getChannelData(i).buffer),raw=atob(data);
          for(let k=0;k<bytes.length;k++)bytes[k]=raw.charCodeAt(k);
        });
        return buffer;
      });
      if(success||failure)promise.then(success,failure);
      return promise;
    }
  }
  let playback;
  globalThis.__installAudioElement=function(el){
    if(el.__hasAudio)return;
    let buffer,url,source,gain,timer,start,offset=0,volume=1,muted=false,epoch=0,ended=false;
    function emit(name){el.dispatchEvent(new Event(name));}
    function level(){if(gain)gain.gain.value=muted?0:volume;}
    function stop(){
      ++epoch;
      clearTimeout(timer);
      if(source){source.stop();source.disconnect();source=null;}
    }
    function position(){
      if(!source)return offset;
      const t=offset+playback.currentTime-start;
      return el.loop?t%buffer.duration:Math.min(buffer.duration,t);
    }
    function begin(){
      if(!gain){gain=playback.createGain();gain.connect(playback.destination);}
      level();
      source=playback.createBufferSource();
      source.buffer=buffer;
      source.loop=!!el.loop;
      source.connect(gain);
      if(offset>=buffer.duration)offset=0;
      start=playback.currentTime;
      source.start(0,offset);
      ended=false;
      if(!el.loop)timer=setTimeout(()=>{
        offset=buffer.duration;
        source.disconnect();source=null;ended=true;
        emit("timeupdate");emit("ended");
      },Math.ceil(1000*(buffer.duration-offset)));
    }
    Object.defineProperties(el,{
      __hasAudio:{value:true},
      paused:{get:()=>!source},ended:{get:()=>ended},
      duration:{get:()=>buffer?buffer.duration:NaN},
      currentTime:{get:position,set(v){
        if(!Number.isFinite(+v))throw new TypeError("Invalid time");
        offset=Math.max(0,+v);ended=false;
        if(source){stop();begin();}
      }},
      volume:{get:()=>volume,set(v){
        if(!(v>=0&&v<=1))throw new DOMException("Invalid volume","IndexSizeError");
        volume=+v;level();emit("volumechange");
      }},
      muted:{get:()=>muted,set(v){muted=!!v;level();emit("volumechange");}}
    });
    el.pause=function(){
      const playing=!!source;offset=position();stop();
      if(playing)emit("pause");
    };
    el.load=function(){stop();offset=0;ended=false;buffer=url=null;emit("emptied");};
    el.canPlayType=type=>/^audio\/(wav|x-wav|mpeg|ogg|flac)(;|$)/i.test(type)?"maybe":"";
    el.play=async function(){
      const src=el.getAttribute("src")||el.src||el.querySelector("source")?.src;
      if(!src)throw new DOMException("Missing audio source","NotSupportedError");
      if(source&&url===src)return;
      if(!playback)playback=new AudioContext();
      if(url!==src||!buffer){
        stop();const id=epoch;
        let bytes;
        if(/^data:audio\/[^,]+;base64,/i.test(src)){
          const raw=atob(src.slice(src.indexOf(",")+1));
          bytes=new Uint8Array(raw.length);
          for(let i=0;i<raw.length;i++)bytes[i]=raw.charCodeAt(i);
          bytes=bytes.buffer;
        }else{
          const response=await fetch(src);
          if(!response.ok)throw new DOMException("Audio load failed","NetworkError");
          bytes=await response.arrayBuffer();
        }
        const decoded=await playback.decodeAudioData(bytes);
        if(id!==epoch)throw new DOMException("Playback interrupted","AbortError");
        buffer=decoded;url=src;emit("loadedmetadata");
        if(id!==epoch)throw new DOMException("Playback interrupted","AbortError");
      }
      begin();emit("play");emit("playing");
    };
  };
  globalThis.Audio=function Audio(src){
    const el=document.createElement("audio");
    globalThis.__installAudioElement(el);
    if(src!==undefined)el.setAttribute("src",String(src));
    return el;
  };
  Object.assign(globalThis,{AudioContext,webkitAudioContext:AudioContext,AudioNode,AudioParam,
    AudioScheduledSourceNode,GainNode,OscillatorNode,ConstantSourceNode,AudioBufferSourceNode,AudioBuffer});
})(globalThis.__audioCommand);

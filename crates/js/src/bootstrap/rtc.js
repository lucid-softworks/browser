// Peer handles belong to one document. The broker owns the network transport.
function installPeers(call,send,media){
  "use strict";
  const peers=new Map();
  let serial=0;
  function emit(target,type,fields={}){
    target.dispatchEvent(Object.assign(new Event(type),fields));
  }
  class RTCSessionDescription {
    constructor({type,sdp=""}){this.type=type;this.sdp=sdp;}
    toJSON(){return {type:this.type,sdp:this.sdp};}
  }
  class RTCIceCandidate {
    constructor({candidate="",sdpMid=null,sdpMLineIndex=null,usernameFragment=null}={}){
      Object.assign(this,{candidate,sdpMid,sdpMLineIndex,usernameFragment});
      const parts=candidate.split(" ");
      if(candidate)Object.assign(this,{address:parts[4],port:+parts[5],protocol:parts[2].toLowerCase(),type:parts[7]});
    }
    toJSON(){
      const {candidate,sdpMid,sdpMLineIndex,usernameFragment}=this;
      return {candidate,sdpMid,sdpMLineIndex,usernameFragment};
    }
  }
  class RTCDataChannel extends EventTarget{
    constructor(pc,key,label,options={}){
      super();
      this.pc=pc;this.key=key;this.label=label;this.protocol=options.protocol||"";
      this.ordered=options.ordered!==false;this.negotiated=false;this.id=null;
      this.maxRetransmits=options.maxRetransmits??null;this.maxPacketLifeTime=options.maxPacketLifeTime??null;
      this.readyState="connecting";this.bufferedAmount=0;this.bufferedAmountLowThreshold=0;
      this.binaryType="arraybuffer";this.sends=Promise.resolve();
      this.messagesSent=this.bytesSent=this.messagesReceived=this.bytesReceived=0;
    }
    send(data){
      if(this.readyState!=="open")throw new DOMException("Channel is not open","InvalidStateError");
      const binary=typeof data!=="string";
      const bytes=!binary?new TextEncoder().encode(data):data instanceof Blob?data:
        data instanceof ArrayBuffer?new Uint8Array(data.slice(0)):
        ArrayBuffer.isView(data)?new Uint8Array(data.buffer,data.byteOffset,data.byteLength).slice():null;
      if(!bytes)throw TypeError("Expected string or binary data");
      const size=bytes.size??bytes.byteLength;
      if(size>65536)throw TypeError("Message exceeds 64 KiB");
      if(this.bufferedAmount+size>1048576)throw new DOMException("Channel buffer full","OperationError");
      this.bufferedAmount+=size;
      this.sends=this.sends.then(async()=>{
        try{
          const view=bytes instanceof Blob?new Uint8Array(await bytes.arrayBuffer()):bytes;
          let raw="";
          for(let i=0;i<size;i+=4096)raw+=String.fromCharCode(...view.subarray(i,i+4096));
          await this.pc.command("send",{id:this.key,data:btoa(raw),binary});
          this.messagesSent++;this.bytesSent+=size;
        }catch(error){emit(this,"error",{error});}
        finally{
          const old=this.bufferedAmount;
          this.bufferedAmount-=size;
          if(old>this.bufferedAmountLowThreshold&&this.bufferedAmount<=this.bufferedAmountLowThreshold)emit(this,"bufferedamountlow");
        }
      });
    }
    close(){
      if(["closing","closed"].includes(this.readyState))return;
      this.readyState="closing";emit(this,"closing");
      this.sends.then(()=>this.pc.command("closeChannel",{id:this.key})).then(()=>this.finish(),()=>this.finish());
    }
    finish(){
      if(this.readyState==="closed")return;
      this.readyState="closed";this.pc.channels.delete(this.key);emit(this,"close");
    }
  }
  class RTCPeerConnection extends EventTarget {
    constructor(config={}){
      super();
      this.policy=config.iceTransportPolicy??"all";
      if(!["all","relay"].includes(this.policy))throw TypeError("Invalid transport policy");
      const servers=(config.iceServers||[]).flatMap(server=>[server.urls??server.url].flat().map(url=>({
        url,username:server.username,credential:server.credential
      })));
      if(servers.some(s=>typeof s.url!=="string"||! /^(stun|turn):/.test(s.url)))
        throw new DOMException("Expected a UDP STUN or TURN server","NotSupportedError");
      this.servers=servers;this.senders=new Map();this.receivers=new Map();
      this.key=++serial;this.channels=new Map();this.next=0;
      this.localDescription=this.remoteDescription=null;
      this.signalingState="stable";this.connectionState=this.iceConnectionState=this.iceGatheringState="new";
      call("rtc",{peer:this.key,method:"new",servers,relay:this.policy==="relay"});peers.set(this.key,this);
    }
    getConfiguration(){return {iceServers:this.servers.map(({url,username,credential})=>({urls:[url],username,credential})),iceTransportPolicy:this.policy,bundlePolicy:"balanced",rtcpMuxPolicy:"require",iceCandidatePoolSize:0};}
    change(property,value){
      if(this[property]===value)return;
      this[property]=value;emit(this,property.toLowerCase()+"change");
    }
    command(method,args={}){
      if(this.connectionState==="closed")return Promise.reject(new DOMException("Peer closed","InvalidStateError"));
      return send("rtc",{peer:this.key,method,...args});
    }
    addTrack(track,...streams){
      if(!(track instanceof MediaStreamTrack)||track.readyState!=="live")
        throw new DOMException("Expected a live track","NotSupportedError");
      const kind=track.kind;
      if(this.senders.has(kind)||this.offerPromise||(this.remoteDescription&&this.signalingState!=="have-remote-offer")||this.signalingState==="closed")
        throw new DOMException("Add one track per kind before negotiation","InvalidStateError");
      const sender={track,replaceTrack:async next=>{
        if(next!==null&&(!(next instanceof MediaStreamTrack)||next.kind!==kind))throw TypeError("Track kind mismatch");
        sender.track=next;
        if(this.connectionState==="connected")this.pump(sender);
      },getStats:()=>this.getStats()};
      this.senders.set(kind,sender);
      if(this.connectionState==="connected")this.pump(sender);
      Promise.resolve().then(()=>emit(this,"negotiationneeded"));
      return sender;
    }
    removeTrack(sender){
      for(const [kind,current] of this.senders)if(current===sender){
        sender.track=null;
        if(!this.offerPromise)this.senders.delete(kind);
        return;
      }
      throw new DOMException("Unknown sender","InvalidAccessError");
    }
    getSenders(){return Array.from(this.senders.values());}
    getReceivers(){return Array.from(this.receivers.values(),r=>r.receiver);}
    async pump(sender){
      const track=sender.track;
      if(!track||sender.pumping===track)return;
      sender.pumping=track;
      const live=()=>this.connectionState==="connected"&&sender.track===track&&track.readyState==="live";
      try{
        while(live()){
          const frame=await media.pull(track);
          if(!live())break;
          if(track.kind==="audio")await this.command("audio",{pcm:frame.pcm});
          else await this.command("video",{...frame,outputWidth:frame.width,outputHeight:frame.height});
        }
      }catch(error){if(live())emit(this,"error",{error});}
      finally{if(sender.pumping===track)sender.pumping=null;}
    }
    createDataChannel(label,options={}){
      if(this.signalingState==="closed")throw new DOMException("Peer closed","InvalidStateError");
      if(this.offerPromise||this.localDescription||this.remoteDescription||this.channels.size>=16||options.negotiated)
        throw new DOMException("Create in-band channels before the initial offer","NotSupportedError");
      if(options.maxRetransmits!=null&&options.maxPacketLifeTime!=null)throw TypeError("Conflicting channel options");
      for(const n of [options.maxRetransmits,options.maxPacketLifeTime])
        if(n!=null&&(!Number.isInteger(n)||n<0||n>65535))throw TypeError("Invalid channel reliability");
      const encoder=new TextEncoder();
      if(encoder.encode(String(label)).length>65535||encoder.encode(String(options.protocol??"")).length>65535)
        throw TypeError("Channel label or protocol too long");
      const channel=new RTCDataChannel(this,++this.next,String(label),options);
      this.channels.set(channel.key,channel);
      if(this.channels.size===1)Promise.resolve().then(()=>emit(this,"negotiationneeded"));
      return channel;
    }
    async createOffer(options={}){
      if(this.signalingState==="closed"||this.remoteDescription)
        throw new DOMException("Cannot offer in the current state","InvalidStateError");
      if(this.offerPromise)return new RTCSessionDescription(await this.offerPromise);
      const channels=Array.from(this.channels.values(),c=>({id:c.key,label:c.label,protocol:c.protocol,ordered:c.ordered,
        maxRetransmits:c.maxRetransmits,maxPacketLifeTime:c.maxPacketLifeTime}));
      const direction=(kind,receive)=>this.senders.has(kind)?(receive?"sendrecv":"sendonly"):(receive?"recvonly":undefined);
      this.offerPromise=this.command("offer",{channels,audio:direction("audio",options.offerToReceiveAudio),video:direction("video",options.offerToReceiveVideo)});
      try{
        this.offer=await this.offerPromise;
        return new RTCSessionDescription(this.offer);
      }catch(error){this.offerPromise=null;throw error;}
    }
    async createAnswer(){
      if(this.signalingState!=="have-remote-offer")throw new DOMException("No remote offer","InvalidStateError");
      return new RTCSessionDescription(this.answer);
    }
    async setLocalDescription(desc){
      desc=desc||await (this.signalingState==="have-remote-offer"?this.createAnswer():this.createOffer());
      const offer=desc.type==="offer";
      if(this.signalingState==="closed"||(offer?this.remoteDescription:this.signalingState!=="have-remote-offer"))
        throw new DOMException("Unexpected local description","InvalidStateError");
      if(desc.sdp!==(offer?this.offer:this.answer)?.sdp||!desc.sdp||!["offer","answer"].includes(desc.type))
        throw new DOMException("Expected generated description","InvalidModificationError");
      this.localDescription=new RTCSessionDescription(desc);
      this.change("signalingState",offer?"have-local-offer":"stable");
      this.change("iceGatheringState","gathering");
      const mid=desc.sdp.match(/^a=mid:([^\r\n]+)/m)?.[1]??"0";
      for(const line of desc.sdp.split(/\r?\n/))if(line.startsWith("a=candidate:"))
        emit(this,"icecandidate",{candidate:new RTCIceCandidate({candidate:line.slice(2),sdpMid:mid,sdpMLineIndex:0})});
      this.change("iceGatheringState","complete");emit(this,"icecandidate",{candidate:null});
    }
    async setRemoteDescription(desc){
      if(desc.type==="offer"&&this.signalingState==="stable"){
        this.answer=new RTCSessionDescription(await this.command("acceptOffer",{sdp:desc.sdp}));
      }else if(desc.type==="answer"&&this.signalingState==="have-local-offer"){
        await this.command("acceptAnswer",{sdp:desc.sdp});
      }else throw new DOMException("Unexpected remote description","InvalidStateError");
      this.remoteDescription=new RTCSessionDescription(desc);
      this.change("signalingState",desc.type==="offer"?"have-remote-offer":"stable");
      if(this.connectionState==="new")this.change("connectionState","connecting");
    }
    get currentLocalDescription(){return this.signalingState==="stable"?this.localDescription:null;}
    get currentRemoteDescription(){return this.signalingState==="stable"?this.remoteDescription:null;}
    get pendingLocalDescription(){return this.signalingState==="have-local-offer"?this.localDescription:null;}
    get pendingRemoteDescription(){return this.signalingState==="have-remote-offer"?this.remoteDescription:null;}
    async addIceCandidate(candidate){
      if(this.signalingState==="closed")throw new DOMException("Peer closed","InvalidStateError");
      if(candidate?.candidate)await this.command("ice",{candidate:candidate.candidate});
    }
    async getStats(){
      const report=new Map();
      for(const c of this.channels.values()){
        const id="channel-"+c.key;
        report.set(id,{id,type:"data-channel",label:c.label,state:c.readyState,protocol:c.protocol,
          dataChannelIdentifier:c.id,timestamp:Date.now(),messagesSent:c.messagesSent,messagesReceived:c.messagesReceived,
          bytesSent:c.bytesSent,bytesReceived:c.bytesReceived});
      }
      return report;
    }
    close(){
      if(!peers.delete(this.key))return;
      call("rtc",{method:"close",peer:this.key});
      for(const r of this.receivers.values())r.source.end();
      for(const c of this.channels.values())c.finish();
      this.change("connectionState","closed");this.change("iceConnectionState","closed");this.change("signalingState","closed");
    }
  }
  Object.assign(globalThis,{RTCPeerConnection,RTCDataChannel,RTCSessionDescription,RTCIceCandidate});
  return ({peer,data:d})=>{
    const pc=peers.get(peer);if(!pc)return;
    if(d.kind==="iceerror")return emit(pc,"icecandidateerror",{url:d.url,errorCode:701,errorText:d.reason});
    if(d.kind==="connected"){pc.change("connectionState","connected");for(const s of pc.senders.values())pc.pump(s);return;}
    if(d.kind==="track"){
      const {track,stream,source}=media.remote(d.media);
      const receiver={track,getStats:()=>pc.getStats()};
      pc.receivers.set(d.media,{receiver,source});
      emit(pc,"track",{track,receiver,streams:[stream],transceiver:{mid:d.mid,receiver,direction:"recvonly"}});
      return;
    }
    if(d.kind==="audio"||d.kind==="video"){pc.receivers.get(d.kind)?.source.push(d);return;}
    if(d.kind==="ice")return pc.change("iceConnectionState",d.state);
    if(d.kind==="failed"){for(const r of pc.receivers.values())r.source.end();pc.change("connectionState","failed");for(const c of pc.channels.values())c.finish();return;}
    if(d.kind==="open"&&d.remote){
      const channel=new RTCDataChannel(pc,d.id,d.label,d);
      channel.id=d.stream;pc.channels.set(d.id,channel);
      emit(pc,"datachannel",{channel});
    }
    const c=pc.channels.get(d.id);if(!c)return;
    if(d.kind==="open"){c.id=d.stream;c.readyState="open";emit(c,"open");}
    if(d.kind==="close")c.finish();
    if(d.kind==="message"){
      const raw=atob(d.data),bytes=new Uint8Array(raw.length);
      for(let i=0;i<raw.length;i++)bytes[i]=raw.charCodeAt(i);
      c.messagesReceived++;c.bytesReceived+=bytes.length;
      const data=!d.binary?new TextDecoder().decode(bytes):c.binaryType==="blob"?new Blob([bytes]):bytes.buffer;
      emit(c,"message",{data});
    }
  };
}

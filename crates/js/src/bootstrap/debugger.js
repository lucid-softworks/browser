// Rooted by the host in the inspected realm. No page global exposes the table.
(()=>{
  const sessions=new Map();
  return async function dispatch(owner,request,reply){
    if(!request){sessions.delete(owner);return;}
    try{
      const {method,params:p}=JSON.parse(request);
      if(!sessions.has(owner))sessions.set(owner,{objects:new Map(),searches:new Map(),next:0});
      const state=sessions.get(owner), objects=state.objects;
      const lookup=id=>{
        if(!objects.has(id))throw Error("Unknown or released object");
        return objects.get(id);
      };
      function remote(value,byValue=false,group=p.objectGroup||""){
        const type=typeof value;
        if(value===null)return {type:"object",subtype:"null",value:null};
        if(type==="undefined")return {type};
        if(type==="bigint"||type==="number"&&(!Number.isFinite(value)||Object.is(value,-0))){
          const text=type==="bigint"?String(value)+"n":Object.is(value,-0)?"-0":String(value);
          return {type,unserializableValue:text,description:text};
        }
        if(!["object","function","symbol"].includes(type)||byValue)return {type,value};
        if(objects.size>=1024)throw Error("Remote object limit reached");
        const objectId=owner+"."+ ++state.next;
        objects.set(objectId,{value,group});
        const result={type,objectId};
        if(Array.isArray(value))result.subtype="array";
        else if(value instanceof Node)result.subtype="node";
        else if(value instanceof Promise)result.subtype="promise";
        else if(value instanceof Date)result.subtype="date";
        else if(value instanceof Map)result.subtype="map";
        else if(value instanceof Set)result.subtype="set";
        else if(value instanceof Error)result.subtype="error";
        return result;
      }
      function argument(arg){
        if(arg.objectId!==undefined)return lookup(arg.objectId).value;
        if(arg.unserializableValue===undefined)return arg.value;
        const s=arg.unserializableValue;
        if(["NaN","-0","Infinity","-Infinity"].includes(s))return Number(s);
        if(/^-?\d+n$/.test(s))return BigInt(s.slice(0,-1));
        throw Error("Invalid argument");
      }
      const done=value=>reply(JSON.stringify({value}));
      if(method==="Runtime.releaseObject"){objects.delete(p.objectId);return done({});}
      if(method==="Runtime.releaseObjectGroup"){
        for(const [id,item] of objects)if(item.group===p.objectGroup)objects.delete(id);
        return done({});
      }
      function nodeById(id){
        if(!Number.isSafeInteger(id)||id<1||id>2147483647||!__nodeType(id-1))throw Error("Invalid node ID");
        return __nodeFor(id-1);
      }
      if(method==="DOM.performSearch"){
        const q=p.query?.trim();
        if(!q||q.length>2048||state.searches.size>=16)throw Error("Invalid query or search limit reached");
        const hits=new Set(),lower=q.toLowerCase();
        try{for(const n of document.querySelectorAll(q))hits.add(n);}catch(_){}
        const stack=[document],ids=[];
        let visited=0;
        while(stack.length){
          const n=stack.pop();
          if(++visited>65536)throw Error("Search document limit reached");
          let match=hits.has(n);
          if(!match&&n.nodeType===1){
            match=n.nodeName.toLowerCase().includes(lower);
            if(!match)for(const name of n.getAttributeNames()){
              if(name.toLowerCase().includes(lower)||n.getAttribute(name).toLowerCase().includes(lower)){match=true;break;}
            }
          }else if(!match&&n.nodeValue)match=n.nodeValue.toLowerCase().includes(lower);
          if(match)ids.push(n.__node+1);
          if(ids.length>8192)throw Error("Too many search results");
          const children=n.childNodes;
          for(let i=children.length-1;i>=0;i--)stack.push(children[i]);
        }
        const searchId=owner+".search."+ ++state.next;
        state.searches.set(searchId,ids);
        return done({searchId,resultCount:ids.length});
      }
      if(method==="DOM.getSearchResults"||method==="DOM.discardSearchResults"){
        const ids=state.searches.get(p.searchId);
        if(!ids)throw Error("Unknown search ID");
        if(method==="DOM.discardSearchResults"){state.searches.delete(p.searchId);return done({});}
        const {fromIndex:a,toIndex:b}=p;
        if(!Number.isInteger(a)||!Number.isInteger(b)||a<0||b<=a||b>ids.length)throw Error("Invalid result range");
        return done({nodeIds:ids.slice(a,b)});
      }
      if(method==="DOM.pushNodesByBackendIdsToFrontend"){
        if(!Array.isArray(p.backendNodeIds)||p.backendNodeIds.length>8192)throw Error("Invalid node list");
        return done({nodeIds:p.backendNodeIds.map(id=>{try{nodeById(id);return id;}catch(_){return 0;}})});
      }
      if(method==="DOM.collectClassNamesFromSubtree"||method==="DOM.getNodesForSubtreeByStyle"){
        const root=nodeById(p.nodeId), classes=new Set(),nodeIds=[];
        const nodes=root.querySelectorAll("*");
        if(nodes.length>8192)throw Error("Subtree limit reached");
        for(const n of [root,...nodes]){
          if(n.nodeType!==1)continue;
          if(method==="DOM.collectClassNamesFromSubtree"){
            for(const name of (n.getAttribute("class")||"").split(/\s+/))if(name)classes.add(name);
          }else{
            const style=getComputedStyle(n);
            if(p.computedStyles.some(s=>style.getPropertyValue(s.name)===s.value))nodeIds.push(n.__node+1);
          }
        }
        return done(method==="DOM.collectClassNamesFromSubtree"?{classNames:Array.from(classes)}:{nodeIds});
      }
      if(method==="DOM.setAttributesAsText"){
        const node=nodeById(p.nodeId);
        if(node.nodeType!==1||typeof p.text!=="string")throw Error("Invalid attributes");
        const item=new DOMParser().parseFromString("<div "+p.text+"></div>","text/html").querySelector("div");
        if(!item)throw Error("Invalid attributes");
        const names=item.getAttributeNames();
        if(p.name&&!names.includes(p.name))node.removeAttribute(p.name);
        for(const name of names)node.setAttribute(name,item.getAttribute(name));
        return done({});
      }
      if(method==="DOM.resolveNode"){
        const id=p.nodeId??p.backendNodeId;
        const node=nodeById(id);
        return done({object:remote(node)});
      }
      if(method==="DOM.requestNode"){
        const node=lookup(p.objectId).value;
        if(!(node instanceof Node))throw Error("Expected a DOM node");
        return done({nodeId:node.__node+1});
      }
      if(method==="Runtime.getProperties"){
        const {value,group}=lookup(p.objectId);
        const result=[],seen=new Set(),initial=state.next;
        try{
          for(let obj=value;obj!=null;obj=p.ownProperties?null:Object.getPrototypeOf(obj)){
            if(seen.has(obj))break;
            seen.add(obj);
            for(const name of Object.getOwnPropertyNames(obj)){
              if(seen.has(name))continue;
              seen.add(name);
              const d=Object.getOwnPropertyDescriptor(obj,name);
              if(!d||p.accessorPropertiesOnly&&"value" in d)continue;
              const prop={name,enumerable:d.enumerable,configurable:d.configurable,isOwn:obj===value};
              if("value" in d){prop.writable=d.writable;prop.value=remote(d.value,false,group);}
              if(d.get)prop.get=remote(d.get,false,group);
              if(d.set)prop.set=remote(d.set,false,group);
              result.push(prop);
              if(result.length>4096)throw Error("Property limit reached");
            }
          }
          return done({result});
        }catch(error){
          for(let i=initial+1;i<=state.next;i++)objects.delete(owner+"."+i);
          throw error;
        }
      }
      let result,group=p.objectGroup;
      const target=p.objectId===undefined?null:lookup(p.objectId);
      if(group===undefined&&target)group=target.group;
      const args=(p.arguments||[]).map(argument);
      try{
        if(method==="Runtime.evaluate")result=(0,eval)(p.expression);
        else if(method==="Runtime.awaitPromise")result=await lookup(p.promiseObjectId).value;
        else if(method==="Runtime.callFunctionOn"){
          const fn=(0,eval)("("+p.functionDeclaration+"\n)");
          result=Reflect.apply(fn,target?target.value:globalThis,args);
        }else throw Error("Unsupported runtime method");
        if(p.awaitPromise)result=await result;
      }catch(error){
        return done({result:{type:"undefined"},exceptionDetails:{text:String(error)}});
      }
      done({result:remote(result,p.returnByValue,group)});
    }catch(error){reply(JSON.stringify({error:String(error)}));}
  };
})()

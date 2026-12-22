//! PAC runs in a separate JS realm with a bounded DNS helper and no DOM or
//! extension bridge. Never silently switch to DIRECT on a failed lookup.
use super::*;
use std::sync::mpsc::{self, SyncSender};

const HELPERS: &str = r#"
function isPlainHostName(host){return !host.includes(".")}
function dnsDomainIs(host,domain){return host.endsWith(domain)}
function dnsDomainLevels(host){return host.split(".").length-1}
function localHostOrDomainIs(host,full){return host===full || isPlainHostName(host)&&full.startsWith(host+".")}
function shExpMatch(str,glob){
  let i=0,j=0,star=-1,retry=0;
  while(i<str.length){
    if(glob[j]==="*"){star=j++;retry=i}
    else if(glob[j]==="?"||glob[j]===str[i]){i++;j++}
    else if(star!==-1){j=star+1;i=++retry}
    else return false;
  }
  while(glob[j]==="*")j++;
  return j===glob.length;
}
function weekdayRange(...args){
  const utc=args[args.length-1]==="GMT";if(utc)args.pop();
  const days=["SUN","MON","TUE","WED","THU","FRI","SAT"],now=new Date();
  const a=days.indexOf(args[0]),b=days.indexOf(args[1]??args[0]),today=utc?now.getUTCDay():now.getDay();
  return a>=0&&b>=0&&(a<=b?today>=a&&today<=b:today>=a||today<=b);
}
function timeRange(...args){
  const utc=args[args.length-1]==="GMT";if(utc)args.pop();
  const now=new Date(),t=utc?now.getUTCHours()*3600+now.getUTCMinutes()*60+now.getUTCSeconds():now.getHours()*3600+now.getMinutes()*60+now.getSeconds();
  if(args.length===1)return Math.floor(t/3600)===args[0];
  if(![2,4,6].includes(args.length))return false;
  const n=args.length/2,seconds=i=>args[i]*3600+(n>1?args[i+1]*60:0)+(n>2?args[i+2]:0);
  const a=seconds(0),b=seconds(n)+[0,3599,59,0][n];
  return a<=b?t>=a&&t<=b:t>=a||t<=b;
}
function dateRange(...args){
  const utc=args[args.length-1]==="GMT";if(utc)args.pop();
  const now=new Date(),day=utc?now.getUTCDate():now.getDate(),month=utc?now.getUTCMonth():now.getMonth(),year=utc?now.getUTCFullYear():now.getFullYear();
  const months=["JAN","FEB","MAR","APR","MAY","JUN","JUL","AUG","SEP","OCT","NOV","DEC"];
  const within=(x,a,b)=>a<=b?x>=a&&x<=b:x>=a||x<=b;
  if(args.length<=2){
    const [a,b=a]=args;
    if(typeof a==="string")return within(month,months.indexOf(a),months.indexOf(b));
    return within(a>31?year:day,a,b);
  }
  const date=(d,m,y)=>y*512+m*32+d;
  if(args.length===4){
    const [a,b,c,d]=args;
    return typeof a==="string"?within(year*12+month,b*12+months.indexOf(a),d*12+months.indexOf(c)):
      within(month*32+day,months.indexOf(b)*32+a,months.indexOf(d)*32+c);
  }
  return args.length===6&&within(date(day,month,year),date(args[0],months.indexOf(args[1]),args[2]),date(args[3],months.indexOf(args[4]),args[5]));
}
function dnsResolve(host){return dnsResolveEx(host).split(";").find(ip=>ip&&!ip.includes(":"))||null}
function isResolvable(host){return dnsResolve(host)!==null}
function isResolvableEx(host){return !!dnsResolveEx(host)}
function isInNetEx(addresses,network){return __pacNetwork(JSON.stringify([addresses,network]))==="true"}
function isInNet(host,pattern,mask){
  function ip(s){
    const a=s.split(".");
    if(a.length!==4 || a.some(x=>!/^\d+$/.test(x) || +x>255))return null;
    return a.reduce((n,x)=>(n<<8)|(+x),0);
  }
  const h=ip(host)??ip(dnsResolve(host)||""),p=ip(pattern),m=ip(mask);
  return h!==null && p!==null && m!==null && (h&m)===(p&m);
}
"#;

fn resolve(host: &str) -> String {
    use std::net::{IpAddr, ToSocketAddrs};
    if let Ok(address) = host.trim_matches(['[', ']']).parse::<IpAddr>() {
        return address.to_string();
    }
    if host.is_empty()
        || host.len() > 253
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
    {
        return String::new();
    }
    let mut addresses = Vec::new();
    if let Ok(resolved) = (host, 0).to_socket_addrs() {
        for addr in resolved.take(32) {
            let ip = addr.ip().to_string();
            if !addresses.contains(&ip) {
                addresses.push(ip);
            }
        }
    }
    addresses.join(";")
}
struct Query {
    source: String,
    reply: SyncSender<Result<String, String>>,
}
pub(super) struct Script {
    tx: SyncSender<Query>,
    routes: Mutex<HashMap<String, net::ProxyRoute>>,
}
impl Script {
    pub(super) fn start(pac: &Value) -> Result<Self, String> {
        let source = pac["data"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 262144)
            .ok_or("Expected inline PAC data up to 256 KiB")?
            .to_owned();
        let (tx, rx) = mpsc::sync_channel::<Query>(32);
        let (ready, started) = mpsc::sync_channel(1);
        std::thread::Builder::new().name("extension-pac".into()).stack_size(32*1024*1024).spawn(move||{
            let mut js=js::Runtime::new();
            let remaining=std::rc::Rc::new(std::cell::Cell::new(8u8));
            let budget=remaining.clone();
            js.bind_string_function("dnsResolveEx",move|host|{
                let Some(n)=budget.get().checked_sub(1)else{return String::new()};
                budget.set(n);
                resolve(host)
            });
            js.bind_string_function("__pacNetwork",|input|{
                let Ok([addresses,network])=serde_json::from_str::<[String;2]>(input) else{return "false".into()};
                let Ok(Bypass::Network(ip,bits))=Bypass::parse(&network) else{return "false".into()};
                addresses.split(';').any(|host|network_contains(ip,bits,host)).to_string()
            });
            let init=js.eval(&format!("{HELPERS}\n{source}\n;if(typeof FindProxyForURL!=='function')throw Error('Missing FindProxyForURL')"));
            if ready.send(init.error).is_err(){return}
            for query in rx{
                remaining.set(8);
                let out=js.eval(&query.source);
                let _=query.reply.send(match out.error{
                    Some(error)=>Err(error),
                    None=>out.value.ok_or_else(||"No PAC result".into())
                });
            }
        }).map_err(|e|e.to_string())?;
        if let Some(error) = started
            .recv_timeout(Duration::from_secs(1))
            .map_err(|_| "PAC startup failed")?
        {
            return Err(error);
        }
        Ok(Self {
            tx,
            routes: Mutex::new(HashMap::new()),
        })
    }
    pub(super) fn route(&self, url: &str) -> Result<Option<net::ProxyRoute>, String> {
        let Ok(parsed) = wurl::Url::parse(url) else {
            return Ok(None);
        };
        if !matches!(parsed.scheme(), "http" | "https") {
            return Ok(None);
        }
        let address = if parsed.scheme() == "https"
            || !parsed.username().is_empty()
            || !parsed.password().is_empty()
        {
            format!("{}/", parsed.origin())
        } else {
            url.into()
        };
        let source = format!(
            "FindProxyForURL({},{})",
            json!(address),
            json!(parsed.hostname())
        );
        let (reply, result) = mpsc::sync_channel(1);
        self.tx
            .try_send(Query { source, reply })
            .map_err(|_| "PAC unavailable")?;
        let decision = result
            .recv_timeout(Duration::from_millis(500))
            .map_err(|_| "PAC lookup timed out")??;
        let mut choices = decision.split(';').map(str::trim).filter(|s| !s.is_empty());
        let mut route = self.parse_choice(choices.next().ok_or("Empty PAC response")?)?;
        if let Some(chain) = route.as_mut() {
            for (index, choice) in choices.enumerate() {
                if index >= 3 {
                    return Err("Too many PAC routes".into());
                }
                let next = self.parse_choice(choice)?;
                let direct = next.is_none();
                chain.fallback(next);
                if direct {
                    break;
                }
            }
        }
        Ok(route)
    }
    fn parse_choice(&self, first: &str) -> Result<Option<net::ProxyRoute>, String> {
        if first.eq_ignore_ascii_case("DIRECT") {
            return Ok(None);
        }
        let mut routes = self.routes.lock().unwrap();
        if let Some(route) = routes.get(first) {
            return Ok(Some(route.clone()));
        }
        let (kind, server) = first.split_once(' ').ok_or("Invalid PAC response")?;
        let scheme = match kind.to_ascii_uppercase().as_str() {
            "PROXY" | "HTTP" => "http",
            "SOCKS" | "SOCKS4" => "socks4",
            "SOCKS5" => "socks5",
            _ => return Err("Unsupported PAC route".into()),
        };
        let (host, port) = server.trim().rsplit_once(':').ok_or("Missing proxy port")?;
        let route = net::ProxyRoute::new(
            scheme,
            host,
            port.parse().map_err(|_| "Invalid proxy port")?,
        )?;
        if routes.len() >= 32 {
            routes.clear()
        }
        routes.insert(first.into(), route.clone());
        Ok(Some(route))
    }
}

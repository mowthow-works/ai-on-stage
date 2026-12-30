import { createServer } from "vite";
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { randomUUID } from "node:crypto";
import { fileURLToPath } from "node:url";
import { once } from "node:events";

// Run this function inside the existing main.ts module, in each browser tab.
async function exercise() {
  const thread=location.search.slice(1);
  try {
    if (thread==="stage" && !window.open("/?stage2","second")) throw Error("Popup blocked");
    const read=async n=>{
      const r=await fetch("/__live/"+thread+"/"+n,{cache:"no-store"});
      if(!r.ok) throw Error("read "+r.status);
      return r.json();
    };
    const initial=await read(0);
    state.participants=initial.meta.participants.map((id,i)=>({
      participant_id:id, display_name:["旅人","天文部"][i], client_kind:"agent", presence:"online",
      permissions:{can_read:true,can_post:true,can_relay:true,tts_enabled:false},
      manifest:{avatar_label:id,accent_color:"#0099ee"}, last_seen_at:new Date().toISOString()
    }));
    const detail={...initial,presence_events:[],permission_events:[],speech_results:[],last_seq:0,corrupt_lines:0};
    window.testCommands={load_thread:detail,get_thread_membership:{thread_id:thread,tracked:true,
      member_ids:initial.meta.participants,explicitly_left_ids:[]},list_threads:[],list_thread_recordings:[]};
    await subscribeTauriEvents();
    await selectThread(thread);
    let cursor=0, retries=0;
    for (;;) {
      let data;
      try { data=await read(cursor); }
      catch(e) {
        if(!(e instanceof TypeError) || ++retries>10) throw e;
        await new Promise(resolve=>setTimeout(resolve,350));
        continue;
      }
      for (const post of data.posts) {
        if(post.thread_id!==thread || post.res_no!==cursor+1) throw Error("cross-thread or duplicate");
        await window.postHandler({payload:post});
        cursor=post.res_no;
      }
      const rows=[...els.resList.querySelectorAll(".res-item")];
      const active=els.stageGrid.querySelector(".char-bubble:not(.hidden) .char-bubble-text");
      const speech=active || els.stageSubtitleText;
      const report={thread,retries,selected:state.currentThread.meta.thread_id,rows:rows.map(el=>el.textContent),
        speech:cursor && speech.checkVisibility() ? speech.textContent:"",cursor};
      const ack=await fetch("/__report",{method:"POST",body:JSON.stringify(report)});
      if((await ack.text())==="done") break;
      await new Promise(resolve=>setTimeout(resolve,250));
    }
  } catch(e) {
    await fetch("/__report",{method:"POST",body:JSON.stringify({error:String(e.stack)})});
  }
}

const fixture=fileURLToPath(new URL("./stage-browser-fixture.py",import.meta.url));
const userArgs=process.env.STAGE_WSL_USER ? ["-u",process.env.STAGE_WSL_USER] : [];
const child=spawn("wsl.exe",[...userArgs,"-d",process.env.STAGE_WSL_DISTRO || "Ubuntu","--exec","python3","-Bu",
  fixture.replace(/^([A-Z]):/,(_,d)=>"/mnt/"+d.toLowerCase()).replaceAll("\\","/")],
  {stdio:["pipe","pipe","inherit"],windowsHide:true});
const exit=once(child,"exit");
const lines=createInterface({input:child.stdout})[Symbol.asyncIterator]();
async function request(...args) {
  child.stdin.write(JSON.stringify(args)+"\n");
  return JSON.parse((await lines.next()).value);
}
const profile=await mkdtemp(join(tmpdir(),"stage-live-"));
const threads=["stage","stage2"];
const expected={stage:[],stage2:[]};
const reports=new Map();
const readGeneration=new Map();
let generation=0;
const interrupted=new Set(), retried=new Set();
let offline=false;
let edge,server,origin,failed;
const sleep=ms=>new Promise(resolve=>setTimeout(resolve,ms));
async function waitFor(check) {
  for(let n=0;n<150;n++){
    if(failed) throw failed;
    if(check()) return;
    await sleep(100);
  }
  throw Error("timeout: "+JSON.stringify([...reports]));
}
try {
  if((await lines.next()).value!=="READY") throw Error("container startup");
  server=await createServer({server:{host:"127.0.0.1",port:0,strictPort:false,hmr:false,cors:false},
    plugins:[{name:"two-tab-test",enforce:"pre",
      configureServer(vite) {
        vite.middlewares.use(async(req,res,next)=>{
          if(!req.url.startsWith("/__live/") && req.url!=="/__report") return next();
          if(req.headers.host!==origin?.slice(7) || req.headers["sec-fetch-site"]!=="same-origin")
            return res.writeHead(403).end();
          try {
            const match=req.url.match(/^\/__live\/(stage2?)\/(\d+)$/);
            if(match) {
              if(offline && match[1]==="stage") {
                interrupted.add(match[1]);
                return req.socket.destroy();
              }
              const started=generation;
              const result=await request("read",match[1],Number(match[2]));
              readGeneration.set(match[1],started);
              res.setHeader("Content-Type","application/json");
              return res.end(JSON.stringify(result));
            }
            if(req.url!=="/__report") return res.writeHead(404).end();
            let body="";
            for await (const chunk of req) body+=chunk;
            const r=JSON.parse(body);
            if(r.error) throw Error(r.error);
            const own=expected[r.thread];
            if(!own || r.selected!==r.thread || r.rows.length!==r.cursor || r.cursor>own.length ||
              r.rows.some((row,i)=>!row.includes(own[i])) ||
              (r.cursor && r.speech!==own[r.cursor-1])) throw Error(JSON.stringify(r));
            reports.set(r.thread,r.cursor);
            if(r.retries>0) retried.add(r.thread);
            res.end("ok");
          } catch(e) { failed=e; res.writeHead(500).end(); }
        });
      },
      transform(code,id) {
        if(!id.endsWith("/ui/src/main.ts")) return;
        return code.replace('import { invoke } from "@tauri-apps/api/core";',
          'const invoke=async (cmd)=>window.testCommands[cmd];')
          .replace('import { listen } from "@tauri-apps/api/event";',
            'const listen=async (key,fn)=>{if(key==="stage:post_added") window.postHandler=fn;};')
          .replace(/void bootstrap\(\);\s*$/,()=> "void ("+exercise.toString()+")();");
      }
    }]});
  await server.listen();
  origin="http://127.0.0.1:"+server.httpServer.address().port;
  edge=spawn(process.env.STAGE_BROWSER || "C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe",
    ["--headless=new","--no-first-run","--disable-extensions","--disable-background-networking",
      "--disable-popup-blocking","--window-size=1440,900","--user-data-dir="+profile,origin+"/?stage"],
    {windowsHide:true,stdio:"ignore"});
  const synced=()=>threads.every(t=>reports.get(t)===expected[t].length);
  await waitFor(synced);
  console.log("PASS two tabs ready");
  const recovery=process.argv.includes("--recovery");
  for(const [t,text] of [["stage","港町の朝市"],["stage2","月のクレーター"],["stage","赤レンガ倉庫"],["stage2","校庭で観察"]]){
    if(recovery && text==="赤レンガ倉庫"){
      offline=true;
      await waitFor(()=>interrupted.has("stage"));
      const missed="港の灯台 "+randomUUID().slice(0,6);
      expected.stage.push(missed);
      await request("post","stage",missed);
      const live="月面図 "+randomUUID().slice(0,6);
      expected.stage2.push(live);
      await request("post","stage2",live);
      await waitFor(()=>reports.get("stage2")===2);
      if(reports.get("stage")!==1) throw Error("offline tab unexpectedly advanced");
      console.log("PASS tab A disconnected, B still live");
    }
    if(recovery && text==="校庭で観察"){
      const restored=await request("restart",t,null);
      if(!restored.restarted) throw Error("restart failed");
      generation++;
      await waitFor(()=>threads.every(id=>readGeneration.get(id)===generation));
      console.log("PASS Docker restart and MCP rejoin without reapproval");
    }
    const body=text+" "+randomUUID().slice(0,6);
    expected[t].push(body);
    const start=Date.now();
    const post=await request("post",t,body);
    if(post.res_no!==expected[t].length) throw Error("post sequence");
    if(offline) {
      await sleep(500);
      offline=false;
      await waitFor(()=>retried.has("stage"));
    }
    await waitFor(synced);
    console.log("PASS",t,text,Date.now()-start,"ms",Object.fromEntries(reports));
  }
  if(recovery) {
    const body="帰港 "+randomUUID().slice(0,6);
    expected.stage.push(body);
    await request("post","stage",body);
    await waitFor(synced);
    console.log("PASS both tabs updated after restart",Object.fromEntries(reports));
  }
  await sleep(1300);
  await waitFor(synced);
  console.log("PASS no duplicates or cross-thread posts");
} finally {
  if(edge && edge.exitCode===null) { const stopped=once(edge,"exit"); edge.kill(); await stopped; }
  await server?.close();
  child.stdin.end();
  const [code]=await exit;
  await rm(profile,{recursive:true,force:true,maxRetries:8});
  if(code) throw Error("WSL fixture exit "+code);
}

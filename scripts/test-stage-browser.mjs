import { createServer } from "vite";
import { execFile, spawn } from "node:child_process";
import { once } from "node:events";
import { promisify } from "node:util";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";

// In-memory test entry and transport. The production UI files remain untouched.
async function browserInvoke(command, {threadId,payload}={}) {
  if (command==="report_speech_progress") return;
  if (command==="report_speech_result") { window.audioReport=payload; return; }
  if (command==="set_selected_thread") return;
  if (command==="list_thread_recordings") return [];
  const response=await fetch("/__fixture/"+threadId+"/"+command);
  if (!response.ok) throw Error(command);
  return response.json();
}
async function probe() {
  const checks = [];
  function check(value, name) {
    if (!value) throw new Error(name);
    checks.push(name);
  }
  try {
    check(!window.__TAURI_INTERNALS__, "no Tauri");
    const cards = () => [...els.stageGrid.querySelectorAll(".stage-card")];
    const cast = () => cards().map(c => c.dataset.participantId).join(",");
    const visible = el => el?.checkVisibility() && el.getBoundingClientRect().width > 0;
    state.participants = ["a","b","c"].map(id => ({
      participant_id:id, display_name:"出演者"+id, client_kind:"agent", presence:"online",
      permissions:{can_read:true,can_post:true,can_relay:true,tts_enabled:false},
      manifest:{avatar_label:id,accent_color:"#0099ee"}, last_seen_at:new Date().toISOString()
    }));
    await enterLobby();
    check(cast()==="a,b,c" && cards().every(visible),"lobby a,b,c");
    if(location.search==="?audio") {
      // 900 ms of PCM with two signal bursts separated by silence.
      const bytes=new Uint8Array(44+14400);
      const view=new DataView(bytes.buffer);
      const label=(offset,s)=>bytes.set(new TextEncoder().encode(s),offset);
      label(0,"RIFF"); label(8,"WAVEfmt "); label(36,"data");
      for(const [offset,n] of [[4,bytes.length-8],[16,16],[24,8000],[28,16000],[40,14400]])
        view.setUint32(offset,n,true);
      for(const [offset,n] of [[20,1],[22,1],[32,2],[34,16]]) view.setUint16(offset,n,true);
      for(let i=0;i<7200;i++) if(i<2400||i>=4800)
        view.setInt16(44+2*i,6000*Math.sin(i*Math.PI/10),true);
      const levels=[];
      const timer=setInterval(()=>levels.push(["a","b","c"].map(id=>state.lipSyncLevels[id]||0)),10);
      await speechPlayer.handleDispatch({speech_id:"test",speaker:"a",engine:"pushed_audio",
        segments:[{text:"音声試験",audio_base64:btoa(String.fromCharCode(...bytes))}]});
      clearInterval(timer);
      const result=window.audioReport;
      check(result?.status==="completed" && Math.abs(result.duration_ms-900)<2,"WAV 900ms completed");
      const pattern=levels.map(([a])=>a>0.3?"1":"0").join("");
      check(/1+0+1+/.test(pattern),"two lip pulses");
      check(levels.every(([,b,c])=>!b&&!c) && state.lipSyncLevels.a===0,"speaker only and reset");
      await fetch("/__audio_result",{method:"POST",body:"PASS "+checks.join(" / ")});
      return;
    }
    triggerParticipantArrivalFx("出演者c","c");
    check(!!els.stageGrid.querySelector(".stage-actor-summoning"),"arrival start");
    await new Promise(resolve=>{
      const observer=new MutationObserver(()=>{
        if(els.stageGrid.querySelector(".stage-actor-drop-enter")) {
          observer.disconnect();
          resolve();
        }
      });
      observer.observe(els.stageGrid,{subtree:true,attributes:true,attributeFilter:["class"]});
      setTimeout(resolve,4200);
    });
    check(!!els.stageGrid.querySelector(".stage-actor-drop-enter"),"arrival landing");
    check(cards().every(c=>c.querySelector(".default-avatar-img")?.naturalWidth>0),"avatar images");
    check(els.stageBgImg.naturalWidth>0 || els.stageBgVideo.videoWidth>0,"background loaded");
    for (const [id,participants] of [["A",["a","b"]],["B",["b","c"]]]) {
      await selectThread(id);
      check(!visible(els.stageSubtitle),"clear prior subtitle");
      check(state.threadMembershipByThread[id]?.tracked,"HTTP membership "+id);
      check(cast()===participants.join(",") && cards().every(visible),"thread "+id+" "+cast());
      const text="発言"+id;
      state.activeSpeechDisplay={mode:"bubble",speakerId:participants[0],speakerName:"司会",text,speaking:true};
      renderSpeechDisplay();
      const bubble=els.stageGrid.querySelector(".char-bubble:not(.hidden)");
      check(visible(bubble)&&bubble.dataset.bubbleFor===participants[0]&&bubble.textContent.includes(text),"bubble "+id);
      state.activeSpeechDisplay.mode="subtitle";
      renderSpeechDisplay();
      check(visible(els.stageSubtitle)&&els.stageSubtitleText.textContent===text,"subtitle "+id);
    }
    await enterLobby();
    check(cast()==="a,b,c" && !visible(els.stageSubtitle),"return to lobby");
    document.body.textContent="PROBE_PASS "+checks.join(" / ");
  } catch(e) {
    if(location.search==="?audio") await fetch("/__audio_result",{method:"POST",body:"FAIL "+e.stack});
    document.body.textContent="PROBE_FAIL "+checks.join(" / ")+" "+e.stack;
  }
}
const audio=process.argv.includes("--audio");
const report=Promise.withResolvers();
const profile=await mkdtemp(join(tmpdir(),"stage-web-test-"));
const server=await createServer({
  server:{host:"127.0.0.1",port:0,strictPort:false,hmr:false},
  plugins:[{name:"stage-browser-test",enforce:"pre",
    configureServer(server) {
      if(audio) server.middlewares.use("/__audio_result",async(req,res)=>{
        if(req.headers["sec-fetch-site"]!=="same-origin") return res.writeHead(403).end();
        let body="";
        for await(const chunk of req) body+=chunk;
        report.resolve(body);
        res.end();
      });
      server.middlewares.use("/__fixture",(req,res)=>{
        const [,id,command]=req.url.split("/");
        const participants={A:["a","b"],B:["b","c"]}[id];
        if (!participants || !["load_thread","get_thread_membership"].includes(command)) {
          res.writeHead(404).end();
          return;
        }
        const meta={thread_id:id,title:id,participants,display_names:{},topic:id,
          mode:"board",max_rounds:0,created_at:new Date().toISOString()};
        res.setHeader("Content-Type","application/json");
        res.end(JSON.stringify(command==="load_thread"
          ? {meta,posts:[],presence_events:[],permission_events:[],speech_results:[],last_seq:0,corrupt_lines:0}
          : {thread_id:id,tracked:true,member_ids:participants,explicitly_left_ids:[]}));
      });
    },
    transform(code,id) {
      if(!id.endsWith("/ui/src/main.ts")) return;
      if(!code.trimEnd().endsWith("void bootstrap();")) throw Error("Unexpected entry");
      return code.replace('import { invoke } from "@tauri-apps/api/core";',
        ()=> "const invoke="+browserInvoke.toString()+";")
        .replace(/void bootstrap\(\);\s*$/,()=> "void ("+probe.toString()+")();");
    },
    transformIndexHtml(html) {
      return html.replace("<head>",'<head><script>addEventListener("error",e=>document.body?.prepend("PROBE_FAIL "+e.message))</script>');
    }
  }]
});
async function runAudio() {
  const edge=spawn(process.env.STAGE_BROWSER || "C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe",
    ["--headless=new","--no-first-run","--mute-audio","--autoplay-policy=no-user-gesture-required",
     "--user-data-dir="+profile,"http://127.0.0.1:"+server.httpServer.address().port+"/?audio"],
    {windowsHide:true,stdio:"ignore"});
  const timer=setTimeout(()=>report.reject(Error("audio timeout")),15000);
  try {
    const result=await report.promise;
    console.log(result);
    if(!result.startsWith("PASS ")) process.exitCode=1;
  } finally {
    clearTimeout(timer);
    if(edge.exitCode===null) { const stopped=once(edge,"exit"); edge.kill(); await stopped; }
  }
}
async function runVisual() {
  const {stdout}=await promisify(execFile)(process.env.STAGE_BROWSER || "C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe",
    ["--headless=new","--no-first-run","--disable-extensions","--disable-background-networking","--window-size=1440,900",
     "--user-data-dir="+profile,"--virtual-time-budget=5000","--dump-dom","http://127.0.0.1:"+server.httpServer.address().port+"/"],
    {timeout:40000,maxBuffer:4e6,windowsHide:true});
  const result=stdout.match(/PROBE_(PASS|FAIL) [^<]+/g)?.filter(x=>!x.includes('e.message'));
  console.log(result?.at(-1)?.slice(0,900)??"No probe result");
  if(!result?.at(-1)?.startsWith("PROBE_PASS")) process.exitCode=1;
}
try {
  await server.listen();
  await (audio ? runAudio() : runVisual());
} finally {
  await server.close();
  await rm(profile,{recursive:true,force:true,maxRetries:5});
}

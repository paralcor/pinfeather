// Synthetic pipe peer only; never loads the product or UIA.
const mode=process.argv[1];let pending="",start;
function frame(v){return JSON.stringify(v)+"\n";}
function final(){const zero=mode==="zero",large=["coalesced","max_final","fragmented"].includes(mode);
  const events=zero?[]:Array.from({length:large?64:2},(_,i)=>({sequence:String(i+1),source:i===0?"product":"target",runtime_relation:i===0?"not_read":"equal",control_type:i===0?"not_read":"edit"}));
  return {schema:mode==="old_final"?1:2,kind:"focus_evidence_final",generation:mode==="stale_final"?"c".repeat(32):start.generation,nonce:start.nonce,
    evidence:{result:zero?"unknown":"recorded",initial_match:true,equal:!zero,different:mode==="conflict",unavailable:false,equal_after_different:false,product:!zero,other:false,unknown_pid:false,quality:zero?"unknown":"complete_local",coverage:"not_proven",pairing:"unpaired",authorizes_paste:false},unsubscribed:true,
    trace:{schema:1,basis:"uia_callback_admission",quality:zero?"unknown":"complete_local",callback_count:String(events.length),events,coverage:"not_proven",pairing:"unpaired",authorizes_paste:false}};
}
function emitFinal(){
  if(mode==="final_eof")return;
  if(mode==="stdout_full"){process.stdout.write("x".repeat(131072));return;}
  if(mode==="stderr_full"){process.stderr.write("x".repeat(131072));return;}
  let text=frame(final());
  if(["coalesced","max_final","final_overflow"].includes(mode))text=text.trimEnd().padEnd(mode==="final_overflow"?16384:16383," ")+"\n";
  if(mode==="fragmented"){let offset=0;const timer=setInterval(()=>{process.stdout.write(text.slice(offset,offset+1024));offset+=1024;if(offset>=text.length)clearInterval(timer);},1);}
  else process.stdout.write(text);
  if(mode==="duplicate_final")process.stdout.write(text);if(mode==="trailing")process.stdout.write("x");
}
process.stdin.on("data",b=>{pending+=b.toString();let i;while((i=pending.indexOf("\n"))>=0){const v=JSON.parse(pending.slice(0,i));pending=pending.slice(i+1);if(!start){start=v;
  if(mode.startsWith("startup_exit")){process.exit(Number(mode.slice(12)));return;}
  if(mode==="malformed_ready"){process.stdout.write("{}\n");return;}
  if(mode==="hang")return;
  if(mode==="eof"){process.stdin.destroy();return;}
  if(mode==="overflow"){process.stdout.write("x".repeat(2000));return;}
  if(mode==="stderr"){process.stderr.write("x".repeat(513));return;}
  const ready={schema:mode==="old_schema"?1:2,kind:mode==="early_final"?"focus_evidence_final":"focus_evidence_ready",generation:v.generation,nonce:mode==="old_nonce"?"c".repeat(32):v.nonce};
  if(mode==="coalesced"){const text=frame(final()).trimEnd().padEnd(16383," ")+"\n";process.stdout.write(frame(ready)+text);}
  else process.stdout.write(frame(ready));
  if(mode==="duplicate_ready")process.stdout.write(frame(ready));
}else if(v.kind==="focus_evidence_stop"&&mode!=="coalesced"){emitFinal();}
}});
process.stdin.on("end",()=>{if(mode==="no_close"||mode==="hang"){setInterval(()=>{},1000);}});

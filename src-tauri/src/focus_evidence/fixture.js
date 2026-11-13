// Explicit synthetic subprocess. Never loads the product or UIA.
const mode=process.argv[1];let pending="",start;
function emit(v){process.stdout.write(JSON.stringify(v)+"\n");}
process.stdin.on("data",b=>{pending+=b.toString();let i;while((i=pending.indexOf("\n"))>=0){const v=JSON.parse(pending.slice(0,i));pending=pending.slice(i+1);if(!start){start=v;
  if(mode==="hang")return;
  if(mode==="eof"){process.exit(0);return;}
  if(mode==="overflow"){process.stdout.write("x".repeat(2000));return;}
  if(mode==="stderr"){process.stderr.write("x".repeat(513));return;}
  emit({schema:1,kind:mode==="early_final"?"focus_evidence_final":"focus_evidence_ready",generation:v.generation,nonce:mode==="old_nonce"?"c".repeat(32):v.nonce});
  if(mode==="duplicate_ready")emit({schema:1,kind:"focus_evidence_ready",generation:v.generation,nonce:v.nonce});
}else if(v.kind==="focus_evidence_stop"){
  if(mode==="hang")return;
  const final={schema:1,kind:"focus_evidence_final",generation:start.generation,nonce:start.nonce,evidence:{result:mode==="zero"?"unknown":"recorded",initial_match:true,equal:mode!=="zero",different:false,unavailable:false,equal_after_different:false,product:mode!=="zero",other:false,unknown_pid:false,quality:mode==="zero"?"unknown":"complete_local",coverage:"not_proven",pairing:"unpaired",authorizes_paste:false},unsubscribed:true};
  emit(final);if(mode==="duplicate_final")emit(final);if(mode==="trailing")process.stdout.write("x");
}}});
process.stdin.on("end",()=>{if(mode==="no_close"||mode==="hang"){setInterval(()=>{},1000);}else process.exit(0);});

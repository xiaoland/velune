import {pathToFileURL} from 'node:url';
import {existsSync,writeFileSync} from 'node:fs';
const [sdk,binary,root,mode]=process.argv.slice(1);
const {resolvePiSdk}=await import(pathToFileURL(sdk).href);
const {SessionManager}=await resolvePiSdk({binary,runtimeTypeId:'pi-1.0'}).importModule('dist/core/session-manager.js');
const manager=SessionManager.create(root,root+'/sessions');
const image={type:'image',mimeType:'image/png',data:'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAusB9Y9Zl1sAAAAASUVORK5CYII='};
const ordinary=mode.startsWith('ordinary-');
const reply=(text,timestamp)=>manager.appendMessage({role:'assistant',content:[{type:'text',text}],api:'openai-responses',provider:'synthetic',model:'alpha',stopReason:'stop',timestamp});
let first,removed,compaction,closing,abandoned,orphan,through;
if(mode!=='empty') {
 first=manager.appendMessage({role:'user',content:[{type:'text',text:'retained original'},image],timestamp:1});
 manager.appendMessage({role:'assistant',content:[{type:'toolCall',id:'paired-tool',name:'read',arguments:{path:'synthetic'}}],api:'openai-responses',provider:'synthetic',model:'alpha',stopReason:'toolUse',timestamp:2});
 manager.appendMessage({role:'toolResult',toolCallId:'paired-tool',toolName:'read',content:[{type:'text',text:'synthetic tool result'}],isError:false,timestamp:3});
 if(ordinary) manager.appendLabelChange(first,'synthetic label');
 manager.appendCustomEntry('synthetic.preserved',{payload:'native custom payload'});
 manager.appendMessage({role:'custom',customType:'synthetic-notice',content:'native custom message',display:true,timestamp:4});
 if(ordinary) {
   closing=reply('retained closing reply',5);
   abandoned=manager.appendMessage({role:'user',content:'abandoned input',timestamp:5});
   manager.branch(closing);
   through=manager.appendCustomEntry('synthetic.turn-metadata',{payload:'metadata after the retained reply'});
 }
 removed=manager.appendMessage({role:'user',content:'retained but later deleted',timestamp:5});
 if(mode.startsWith('ordinary-orphan')) orphan=reply('later orphan reply',6);
}
if(mode==='compaction-carry-edits') {
 manager.appendMessage({role:'system',content:'synthetic retained system checkpoint',timestamp:6});
 compaction=manager.appendCompaction('synthetic compaction display summary',removed,12);
}
const selected=mode==='ordinary-orphan' ? undefined : manager.appendMessage({role:'user',content:'selected old input',timestamp:6});
if(ordinary) {
 if(selected) reply('later closing reply',7);
 manager.appendContextEdit(first,{content:'retained edited'});
 manager.appendContextEdit(removed,null);
}
if(mode==='carry-edits' || mode==='compaction-carry-edits') {
 manager.appendContextEdit(first,{content:[{type:'text',text:'retained edited'},image]});
 manager.appendContextEdit(removed,null);
}
const path=manager.getSessionFile();
// A user-only synthetic source may not have crossed the SDK persistence fence.
// Materialize only its own SDK-produced header/entries, never real history.
if(!existsSync(path)) writeFileSync(path,[manager.getHeader(),...manager.getEntries()].map(record=>JSON.stringify(record)).join('\n')+'\n',{flag:'wx',mode:0o600});
console.log(JSON.stringify({path,selected,first,compaction,closing,abandoned,orphan,through}));

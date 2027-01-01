import {it,expect} from "vitest";
import {exportHtmlAsync,exportMarkdown} from "../src/export";
import {mockSessions} from "../src/data/mockSessions";
const s=mockSessions.refactor;
function chat(text:string) {
  return {...s,session:{...s.session,title:"two / odd: titles ?* <>"},
    messages:[{...s.messages[0],role:"system" as const,text}],
    toolCalls:[{...s.toolCalls[0],name:"tool",seq:2,status:"error" as const,error:text,result_summary:text}]};
}
it("masks a supported email in machine and failure rows",async()=>{
  const v=chat("sample@example.org");
  for(const doc of [exportMarkdown(v,{redact:true}),await exportHtmlAsync(v,{redact:true})]){
    expect(doc).toContain("[masked email]");
    expect(doc).not.toContain("sample@example.org");
  }
});
for(const text of ['{"password":"inventedBlueMarble"}','password="Demo!inventedBlueMarble"','password=inventedBlueMarble']){
  it("masks the whole password in "+text,async()=>{
    const v=chat(text);
    const docs=[exportMarkdown(v,{redact:true}),await exportHtmlAsync(v,{redact:true})];
    console.log(text,docs.map(d=>d.match(/.{0,48}inventedBlueMarble.{0,24}/)?.[0]));
    expect(docs.map(d=>d.includes("inventedBlueMarble"))).toEqual([false,false]);
  });
}
it("keeps all rows in order through chunk boundaries", async()=>{
  const v={...chat(""),toolCalls:[],messages:Array.from({length:251},(_,i)=>({...s.messages[0],id:"m"+i,seq:i+1,role:i%2?"assistant" as const:"user" as const,text:"probeRow"+(1000+i)}))};
  for(const doc of [exportMarkdown(v),await exportHtmlAsync(v)]){
    expect(doc.match(/probeRow\d+/g)).toEqual(v.messages.map(m=>m.text));
  }
});

// Offline tests. No browser, native host or account access.
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const assert = require("node:assert/strict");
const crypto = require("node:crypto");
const read = name => fs.readFileSync(path.join(__dirname, "extension", name), "utf8");
const manifest = JSON.parse(read("manifest.json"));
const hash = crypto.createHash("sha256").update(Buffer.from(manifest.key, "base64")).digest("hex");
const id = [...hash.slice(0, 32)].map(c => "abcdefghijklmnop"[parseInt(c, 16)]).join("");
assert.equal(id, "jbjmpmglpmkoigaipijeghngnhnehigd");
const parse = vm.runInNewContext(read("balance.js") + "\nremainingCents");
assert.equal(parse("Credit balance\n$0.00"), 0);
assert.equal(parse("Credits remaining: $1,234.5 USD"), 123450);
assert.equal(parse("$47.03 remaining"), 4703);
for (const invalid of ["Amount spent\n$4.00", "Remaining\n$1 / $100", "Remaining\n$1.012",
  "Credit balance\n€20", "Credit balance\n-$50", "Remaining: $1\nRemaining: $1",
  "Remaining $1,23", "Remaining $1000001", "Credits remaining: $15 CAD"]) {
  assert.equal(parse(invalid), null, invalid);
}
const queue = [], sent = [];
let reloads = 0;
const context = {
  document: {body:{innerText:"Credit balance\n$12.34\nPrivate data"}, hidden:false,
    querySelector: () => null, addEventListener: (_, fn) => queue.push(fn)},
  location: {href:manifest.content_scripts[0].matches[0],reload:()=>reloads++},
  chrome: {runtime: {sendMessage:async m=>sent.push(m)}},
  setTimeout: (fn,delay)=>queue.push(fn)
};
vm.runInNewContext(read("balance.js") + read("read.js"), context);
queue.shift()(); // sample
queue.shift()(); // visible tab must not reload
assert.equal(reloads,0);
queue.shift()(); // stable second sample
assert.equal(JSON.stringify(sent),'[{"cents":1234}]');
context.document.hidden=true;
queue.shift()();
assert.equal(reloads,1);
let receive;
const native=[];
const browser={
  action:{onClicked:{addListener:()=>{}},setBadgeText:()=>{}},
  runtime:{
    id, onMessage:{addListener:handler=>{ receive=handler; }},
    sendNativeMessage:async (name, message)=>{native.push([name,message]);return {ok:true};}
  }
};
vm.runInNewContext(read("host.js"),{chrome:browser});
const sender={id,frameId:0,url:context.location.href};
for(const wrong of [{...sender,url:"https://example.com"}, {...sender,frameId:1}, {...sender,id:"other"}]) {
  receive({cents:1},wrong);
}
for(const cents of [-1, null, "100", 1.2, 100000001]) receive({cents},sender);
assert.equal(native.length,0);
receive({cents:42,extra:"discard"},sender);
assert.equal(JSON.stringify(native),JSON.stringify([["io.github.jx3yang.nightwire.credits",{cents:42}]]));
console.log("Balance parser, extension ID, snapshot payload and hidden-tab refresh passed.");

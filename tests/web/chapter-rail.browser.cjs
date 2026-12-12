"use strict";
// No routing interception. Chromium must be free to serve a week-fresh entry.
const {test}=require("node:test");
const assert=require("node:assert/strict");
const http=require("node:http");
const {once}=require("node:events");
const path=require("node:path");
const {chromium}=require(process.env.PLAYWRIGHT_MODULE||"playwright");

async function rail(t,reply){
  const server=http.createServer((request,response)=>{
    if(request.url.startsWith("/api/"))return reply(request,response);
    response.writeHead(200,{"Content-Type":"text/html"});
    response.end('<div id="modal"></div><div id="player"></div><section id="watch-rail"></section>');
  });
  server.listen(0,"127.0.0.1");
  await once(server,"listening");
  t.after(()=>{server.close();server.closeAllConnections();});
  const browser=await chromium.launch();
  t.after(()=>browser.close());
  const page=await browser.newPage();
  page.setDefaultTimeout(3500);
  await page.goto("http://127.0.0.1:"+server.address().port);
  const root=path.resolve(__dirname,"../../crates/plurxd/src/web");
  await page.addStyleTag({content:".watch-chapters{display:flex;width:300px;overflow:auto}.watch-chapter{flex:0 0 120px;min-width:0}.watch-chapter-art img{width:100%}.watch-chapter-art{display:block;height:60px}"});
  for(const file of ["core/file-context.js","player/watch-presentation.js","detail/watch-browser.js"])
    await page.addScriptTag({path:path.join(root,file)});
  await page.evaluate(()=>{
    Object.assign(window,{TOKEN:"test",AUTH_GENERATION:1,PLAYER:{fileId:7},tok:String,esc:String,
      fmtDur:String,clockFromSec:String,watchMarkChapter:()=>{}});
    window.render=(count,accepted=true)=>{
      const file={id:7,size:123,duration_ms:60000,chapters:Array.from({length:count},(_,i)=>({start_ms:i*1000}))};
      WATCH??={folds:{rail:true}};
      WATCH.accepted=accepted?"1":null;
      WATCH.page={item:{kind:"movie"},files:[file]};
      watchRenderChapters();
    };
  });
  return page;
}

test("chapter rail revalidates same-size replacements and reuses unchanged JPEGs",async t=>{
  let version=1;
  const validators=[];
  const page=await rail(t,(request,response)=>{
    const tag='"ch-7-123-'+version+'-0"';
    validators.push(request.headers["if-none-match"]);
    const hit=validators.at(-1)===tag;
    response.writeHead(hit?304:200,{"Content-Type":"image/jpeg","Cache-Control":"private, max-age=604800",ETag:tag});
    response.end(hit?undefined:images[version-1]);
  });
  const images=(await page.evaluate(()=>[10,20].map(width=>{
    const canvas=document.createElement("canvas");
    canvas.width=width;canvas.height=10;
    return canvas.toDataURL("image/jpeg").split(",")[1];
  }))).map(data=>Buffer.from(data,"base64"));
  for(version of [1,1,2]){
    await page.evaluate(()=>render(1));
    await page.waitForSelector(".watch-chapter-art img");
    assert.equal(await page.locator(".watch-chapter-art img").evaluate(img=>img.naturalWidth),version*10);
  }
  assert.deepEqual(validators,[undefined,'"ch-7-123-1-0"','"ch-7-123-1-0"']);
});

test("fold and detach cancel active chapter requests and reopening starts a new queue",async t=>{
  let opened=0,closed=0;
  const page=await rail(t,(_,response)=>{
    opened++;
    response.on("close",()=>closed++);
  });
  const waitFor=require("node:timers/promises").setTimeout;
  const counts=async (started,ended)=>{
    for(let n=0;n<100&&(opened!==started||closed!==ended);n++)await waitFor(20);
    assert.deepEqual([opened,closed],[started,ended]);
  };
  await page.evaluate(()=>render(20,false));
  await waitFor(100);
  await counts(0,0);
  await page.evaluate(()=>render(20));
  await counts(2,0);
  await page.evaluate(()=>watchToggleFold("rail"));
  await counts(2,2);
  await page.evaluate(()=>watchToggleFold("rail"));
  await counts(4,2);
  await page.evaluate(()=>watchDetach());
  await counts(4,4);
});

test("only transient chapter failures retry once and cancellation clears backoff",async t=>{
  const attempts=[0,0,0];
  const page=await rail(t,(request,response)=>{
    const i=Number(request.url.split("/")[6]);
    attempts[i]++;
    response.writeHead([503,404,202][i],{"Cache-Control":"no-store"});
    response.end();
  });
  await page.clock.install();
  await page.evaluate(()=>{
    const schedule=window.setTimeout;
    window.backoffs=0;
    window.setTimeout=(fn,delay,...args)=>{
      if(delay===4000)window.backoffs++;
      return schedule(fn,delay,...args);
    };
    render(3);
  });
  await page.waitForSelector(".watch-art-missing");
  await page.waitForFunction(()=>window.backoffs===2);
  assert.deepEqual(attempts,[1,1,1]);
  await page.clock.fastForward(4100);
  await page.waitForFunction(()=>document.querySelectorAll(".watch-art-missing").length===3);
  assert.deepEqual(attempts,[2,1,2]);
  await page.evaluate(()=>render(1));
  await page.waitForFunction(()=>window.backoffs===3);
  await page.evaluate(()=>watchToggleFold("rail"));
  await page.clock.fastForward(31000);
  assert.deepEqual(attempts,[3,1,2]);
});

test("small-memory chapter strip loads only visible tiles and releases scrolled images",async t=>{
  const requested=[];
  const page=await rail(t,(request,response)=>{
    requested.push(Number(request.url.split("/")[6]));
    response.writeHead(200,{"Content-Type":"image/jpeg"});
    response.end(jpeg);
  });
  const jpeg=Buffer.from(await page.evaluate(()=>{
    Object.defineProperty(navigator,"deviceMemory",{value:2});
    return document.createElement("canvas").toDataURL("image/jpeg").split(",")[1];
  }),"base64");
  await page.evaluate(()=>render(50));
  await page.waitForFunction(()=>document.querySelectorAll(".watch-chapter-art img").length===3);
  assert.deepEqual(requested.sort((a,b)=>a-b),[0,1,2]);
  await page.evaluate(()=>{const strip=document.querySelector(".watch-chapters");strip.scrollLeft=strip.scrollWidth;});
  await page.waitForSelector('[data-watch-chapter="49"] img');
  assert.equal(await page.locator('[data-watch-chapter="0"] img').count(),0);
  assert.deepEqual(requested.sort((a,b)=>a-b),[0,1,2,47,48,49]);
});

test("deadline frees a stalled chapter slot and late results cannot paint after detach",async t=>{
  const page=await rail(t,(_,response)=>response.end());
  await page.clock.install();
  await page.evaluate(()=>{
    window.calls=[];
    window.fetch=(_,init)=>new Promise((resolve,reject)=>{
      calls.push({signal:init.signal,resolve});
      if(calls.length===1)init.signal.addEventListener("abort",()=>reject(init.signal.reason));
    });
    render(3);
  });
  await page.waitForFunction(()=>calls.length===2);
  await page.clock.fastForward(30100);
  await page.waitForFunction(()=>calls.length===3);
  assert.equal(await page.evaluate(()=>calls[0].signal.aborted),true);
  await page.evaluate(async()=>{
    watchDetach();
    const blob=await new Promise(resolve=>document.createElement("canvas").toBlob(resolve,"image/jpeg"));
    for(const call of calls)call.resolve(new Response(blob));
  });
  await page.clock.fastForward(5000);
  assert.equal(await page.evaluate(()=>calls.every(c=>c.signal.aborted)&&calls.length===3),true);
  assert.equal(await page.locator(".watch-chapter-art img").count(),0);
});

// Check the production UI through two real cores, Python transport and real browser CDP.
import { spawn, spawnSync } from 'node:child_process';
import { createServer } from 'node:http';
import { createInterface } from 'node:readline';
import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve, dirname, basename } from 'node:path';
import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { createRequire } from 'node:module';

const root = resolve('../../..');
const { WebSocketServer } = createRequire(join(root, 'infra/remote-relay/package.json'))('ws');
let uiProxy;
let holdSessionReplies = false;
let holdAttachmentReplies = false;
let rejectMessage = false;
let disconnectMessageReply = false;
let attachmentRequests = 0;
const heldReplies = [];
const temp = mkdtempSync(join(tmpdir(), 'henia-office-build-'));
const children = [];
const providerRequests = [];
let projectsUnavailable = false;
const adapter = process.env.HENIA_TEST_SPACE_ADAPTER ?? 'web_platform';
const platform = createServer((req, res) => {
  res.setHeader('Content-Type', 'application/json');
  if (req.url === '/v1/models') res.end(JSON.stringify({data:[{id:'office-test-model',context_length:32000}]}));
  else if (req.url === '/v1/chat/completions') {
    let body=''; req.on('data', (part) => { body+=part; });
    req.on('end', () => {
      providerRequests.push(JSON.parse(body));
      res.setHeader('Content-Type','text/event-stream');
      if(JSON.parse(body).messages.at(-1)?.content==='Office survives disconnect'){
        res.write('data: '+JSON.stringify({choices:[{index:0,delta:{content:'Work started. '}}]})+'\n\n');
        setTimeout(()=>res.end('data: '+JSON.stringify({choices:[{index:0,delta:{content:'Finished while desktop disconnected.'}}]})+'\n\ndata: '+JSON.stringify({choices:[{index:0,delta:{},finish_reason:'stop'}],usage:{prompt_tokens:100,completion_tokens:10,total_tokens:110}})+'\n\ndata: [DONE]\n\n'),1200);
        return;
      }
      const answer=JSON.parse(body).messages.at(-1)?.content==='Office document question'?'Saved `docs/MOBILE-APP.md`. [Document](docs/MOBILE-APP.md)':'Office transport reply.';
      res.end('data: '+JSON.stringify({choices:[{index:0,delta:{content:answer}}]})+'\n\ndata: '+JSON.stringify({choices:[{index:0,delta:{},finish_reason:'stop'}],usage:{prompt_tokens:100,completion_tokens:10,total_tokens:110}})+'\n\ndata: [DONE]\n\n');
    });
  }
  else if (req.url === '/api/projects') { if (projectsUnavailable) { res.statusCode = 503; res.end('{}'); } else res.end(JSON.stringify([{ id: 1, name: 'alpha' }, { id: 2, name: 'beta' }])); }
  else if (req.url === '/api/stands') res.end('[]');
  else if (req.url === '/api/sessions') res.end(JSON.stringify([{id:7,project:'alpha',tool:'mock',path:'home/dev/.claude/projects/alpha/11111111-1111-4111-8111-111111111111.jsonl',title:'Existing office conversation',cwd:'/projects/alpha',started:10,last:20}]));
  else if (req.url?.startsWith('/api/sessions/7/events')) res.end(JSON.stringify({events:[{id:1,ts:20,role:'assistant',kind:'text',text:'Existing platform answer.'}]}));
  else { res.setHeader('Content-Type', 'text/html'); res.end('<title>Private test workspace</title>'); }
});
const delay = (ms) => new Promise((r) => setTimeout(r, ms));
async function until(test, name) {
  for (let i = 0; i < 200; i++) { try { const value = await test(); if (value) return value; } catch {} await delay(100); }
  throw Error(`Timed out: ${name}`);
}
function child(exe, args, options = {}) {
  const process = spawn(exe, args, { stdio: ['ignore', 'pipe', 'inherit'], windowsHide: true, ...options });
  children.push(process); return process;
}
function startup(process) {
  return new Promise((resolve, reject) => {
    process.once('error', reject);
    process.once('exit', () => reject(Error('Test process exited before startup')));
    createInterface({ input: process.stdout }).once('line', (line) => { try { resolve(JSON.parse(line)); } catch (e) { reject(e); } });
  });
}
let socket, cdp, profileId;
let seq = 0;
const pending = new Map();
const remotePending = new Map();
const remoteEvents = [];
let remoteHello;
const request = (command) => new Promise((resolve, reject) => {
  const id = ++seq; pending.set(id, { resolve, reject }); socket.send(JSON.stringify({ id, command }));
});
let cdpSeq = 0;
const cdpPending = new Map();
const send = (method, params = {}) => new Promise((resolve, reject) => {
  const id = ++cdpSeq; cdpPending.set(id, { resolve, reject }); cdp.send(JSON.stringify({ id, method, params }));
});
async function evaluate(expression) {
  const result = await send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
  if (result.exceptionDetails) throw Error(JSON.stringify(result.exceptionDetails));
  return result.result.value;
}
async function shot(name) {
  const {data}=await send('Page.captureScreenshot',{format:'png'});
  writeFileSync(join(root,'target',`office-repair-${name}.png`),Buffer.from(data,'base64'));
}
async function composerFits(label) {
  let geometry;
  await until(async()=>{
    geometry=await evaluate(`(()=>{const e=document.querySelector('.space-runtime iframe')?.contentDocument?.querySelector('.comp textarea');if(!e||!e.clientWidth)return null;const w=e.ownerDocument.defaultView,s=w.getComputedStyle(e),before=e.clientHeight,height=e.style.height;e.style.height='auto';const natural=Math.min(parseFloat(s.maxHeight)||Infinity,e.scrollHeight);e.style.height=height;return {width:e.clientWidth,height:before,natural,text:e.value};})()`);
    return geometry&&Math.abs(geometry.height-geometry.natural)<=2;
  },label);
  console.log(JSON.stringify({composerFit:label,...geometry}));
}
try {
  await new Promise((ok) => platform.listen(0, '127.0.0.1', ok));
  const origin = `http://127.0.0.1:${platform.address().port}`;
  const office = join(temp, 'office');
  for (const name of ['alpha', 'beta']) mkdirSync(join(office, 'projects', name), { recursive: true });
  mkdirSync(join(office,'projects/alpha/docs'),{recursive:true});
  writeFileSync(join(office,'projects/alpha/docs/MOBILE-APP.md'),'# Mobile application\n\nRead from the authenticated Office bridge.');
  writeFileSync(join(office,'projects/alpha/.env'),'PRIVATE_FIXTURE=hidden');
  const coreExe = join(process.env.CARGO_TARGET_DIR ?? join(root, 'target'), 'debug', process.platform === 'win32' ? 'henia-core.exe' : 'henia-core');
  // Runtime accepts an executable inside its own root; use a separate owned copy.
  const { copyFileSync } = await import('node:fs');
  const officeExe = join(office, basename(coreExe)); copyFileSync(coreExe, officeExe);
  const python = process.env.HENIA_TEST_PYTHON ?? (process.platform === 'win32' ? 'python' : 'python3');
  const bridge = child(python, ['-B', join(root, 'crates/henia-core/src/office_server.py'), '--root', office, '--token-file', join(office, 'token'), '--origin', origin, '--port', '0', '--core', officeExe, '--data-dir', join(office, 'data')]);
  const bridgeUrl = `http://127.0.0.1:${(await startup(bridge)).port}`;
  const token = readFileSync(join(office, 'token'), 'utf8').trim();
  const started = await fetch(bridgeUrl + '/rpc', { method: 'POST', headers: { Authorization: `Bearer ${token}`, 'Content-Type': 'application/json' }, body: JSON.stringify({ op: 'start_core', executable: officeExe, data_dir: join(office, 'data') }) }).then((r) => r.json());
  assert.equal(started.result?.running, true);
  const core = child(coreExe, ['serve', '--port', '0'], { env: { ...process.env, HENIA_DATA_DIR: join(temp, 'local') } });
  const hello = await startup(core);
  const endpoint = `ws://127.0.0.1:${hello.port}/ws?token=${hello.token}`;
  uiProxy = new WebSocketServer({ host:'127.0.0.1', port:0 });
  await new Promise(ok=>uiProxy.once('listening',ok));
  const uiEndpoint = `ws://127.0.0.1:${uiProxy.address().port}`;
  uiProxy.on('connection',client=>{
    const upstream = new WebSocket(endpoint), queued = [], snapshots = new Set(), disconnectReplies = new Set();
    upstream.onopen=()=>{for(const packet of queued)upstream.send(packet);};
    client.on('message',packet=>{
      const text=String(packet),message=JSON.parse(text),c=message.command;
      if(c?.type==='SpaceCoreSend'){
        const inner=JSON.parse(c.data);
        if(inner.command?.type==='SaveAttachment')attachmentRequests++;
        if((holdAttachmentReplies&&inner.command?.type==='SaveAttachment')||(rejectMessage&&inner.command?.type==='SendMessage')){
          client.send(JSON.stringify({kind:'response',id:message.id,error:null,result:{type:'Ok'}}));
          if(rejectMessage&&inner.command.type==='SendMessage')client.send(JSON.stringify({kind:'event',session_id:'',event:{type:'SpaceCoreMessage',space_id:c.space_id,connection_id:c.connection_id,data:JSON.stringify({kind:'response',id:inner.id,error:'Delivery rejected by test core',result:null})}}));
          return;
        }
        if(inner.command?.type==='GetSession')snapshots.add(`${c.space_id}/${c.connection_id}/${inner.id}`);
        if(disconnectMessageReply&&inner.command?.type==='SendMessage')disconnectReplies.add(`${c.space_id}/${c.connection_id}/${inner.id}`);
      }
      if(upstream.readyState===1)upstream.send(text);else queued.push(text);
    });
    upstream.onmessage=({data})=>{
      const message=JSON.parse(String(data)),e=message.event;
      if(e?.type==='SpaceCoreMessage'){
        const inner=JSON.parse(e.data),key=`${e.space_id}/${e.connection_id}/${inner.id}`;
        if(inner.kind==='response'&&disconnectReplies.delete(key)){
          disconnectMessageReply=false;
          client.close(1012,'test host reconnect after delivery');
          upstream.close();
          return;
        }
        if(inner.kind==='response'&&snapshots.delete(key)&&holdSessionReplies){heldReplies.push(()=>{if(client.readyState===1)client.send(String(data));});return;}
      }
      if(client.readyState===1)client.send(String(data));
    };
    client.on('close',()=>upstream.close());
    upstream.onclose=()=>client.close();
  });
  socket = new WebSocket(endpoint);
  await new Promise((ok, fail) => {
    socket.onerror = fail;
    socket.onmessage = ({ data }) => {
      const message = JSON.parse(data);
      if (message.kind === 'hello') ok();
      else if (message.kind === 'response') {
        const p = pending.get(message.id); pending.delete(message.id);
        if (message.error) p?.reject(Error(message.error)); else p?.resolve(message.result);
      } else if (message.event?.type === 'SpaceCoreMessage') {
        const inner = JSON.parse(message.event.data);
        if (inner.kind === 'hello') remoteHello?.();
        if (inner.kind === 'response') {
          const p=remotePending.get(inner.id);remotePending.delete(inner.id);
          if(inner.error)p?.reject(Error(inner.error));else p?.resolve(inner.result);
        }
        if(inner.kind==='event')remoteEvents.push(inner);
      }
    };
  });
  const saved = await request({ type: 'SaveSpace', space: { id: '', name: 'Office build test', url: origin, adapter, projects: [], engines: [], connected: false, error: null, policy: { demo_branch: 'demo', production_branch: 'main', notes: '' } } });
  profileId = saved.space.id;
  await request({ type: 'OpenSpace', space_id: profileId });
  if(adapter==='web_platform')await request({ type: 'RefreshSpace', space_id: profileId });
  const connected=await request({ type: 'ConnectSpaceRuntime', space_id: profileId, url: bridgeUrl, token });
  const connection=randomUUID();
  const remoteReady=new Promise((ok)=>{remoteHello=ok;});
  await request({type:'OpenSpaceRuntime',space_id:profileId,connection_id:connection});
  await remoteReady;
  const remote=async(command)=>{
    const id=++seq;
    const answer=new Promise((resolve,reject)=>remotePending.set(id,{resolve,reject}));
    await request({type:'SpaceCoreSend',space_id:profileId,connection_id:connection,data:JSON.stringify({id,command})});
    return answer;
  };
  const {provider}=await remote({type:'SaveProvider',provider:{id:null,name:'Office test',kind:'openai_compatible',base_url:origin+'/v1',api_key:'test-only',role:'chat'}});
  const {session}=await remote({type:'CreateSession',project_path:connected.space.projects[0].path});
  await remote({type:'SetModel',session_id:session.info.id,provider_id:provider.id,model:'office-test-model'});
  const prompt=await remote({type:'GetSystemPrompt',session_id:session.info.id});
  assert(prompt.prompt.text.includes('Production branch: main.'));
  assert(prompt.prompt.text.includes('Demo branch: demo.'));
  await remote({type:'SaveCustomAgent',agent:{id:'office-mock',name:'Office scripted ACP',command:join(dirname(coreExe),process.platform==='win32'?'mock_acp.exe':'mock_acp'),args:[]}});
  const {session:external}=await remote({type:'CreateSession',project_path:connected.space.projects[1].path,agent_id:'office-mock'});
  await until(async()=> (await remote({type:'GetSession',session_id:external.info.id})).session.info.model==='fast','scripted office ACP startup');
  const briefing=async()=>{
    const start=remoteEvents.length;
    await remote({type:'SendMessage',session_id:external.info.id,text:'show briefing'});
    await until(()=>remoteEvents.slice(start).some(m=>m.session_id===external.info.id&&m.event.type==='TurnFinished'),'scripted office ACP turn');
    const own=remoteEvents.slice(start).filter(m=>m.session_id===external.info.id);
    const error=own.find(m=>m.event.type==='Error');
    assert(!error,JSON.stringify(error?.event));
    assert(own.some(m=>m.event.type==='TextDelta'),JSON.stringify(own.map(m=>({type:m.event.type,reason:m.event.reason}))));
    return remoteEvents.slice(start).filter(m=>m.session_id===external.info.id&&m.event.type==='TextDelta').map(m=>m.event.text).join('');
  };
  const firstBriefing=await briefing();
  assert(firstBriefing.includes('Production branch: main.'),JSON.stringify(firstBriefing));
  const policy=async(production_branch)=>{
    const value=await fetch(bridgeUrl+'/rpc',{method:'POST',headers:{Authorization:`Bearer ${token}`,'Content-Type':'application/json'},body:JSON.stringify({op:'set_policy',policy:{production_branch,demo_branch:'demo',notes:''}})}).then(r=>r.json());
    assert.equal(value.result?.saved,true);
  };
  await policy('release');
  const updatedBriefing=await briefing();
  assert(updatedBriefing.includes('Production branch: release.'));
  assert(!updatedBriefing.includes('Production branch: main.'));
  const repeatedBriefing=await briefing();
  assert(repeatedBriefing.endsWith('\n\nshow briefing'));
  assert(repeatedBriefing.includes('stop and reap temporary test processes'));
  assert(!repeatedBriefing.includes('Production branch:'));
  await policy('main');
  await remote({type:'SendMessage',session_id:session.info.id,text:'Office survives disconnect'});
  await until(()=>remoteEvents.some(m=>m.session_id===session.info.id&&m.event.type==='TextDelta'&&m.event.text.includes('Work started.')),'office work started before closing connection');
  await request({type:'CloseSpaceRuntime',space_id:profileId,connection_id:connection});
  await delay(1600);
  const reconnected=new Promise(ok=>{remoteHello=ok;});
  await request({type:'OpenSpaceRuntime',space_id:profileId,connection_id:connection});
  await reconnected;
  const continued=(await remote({type:'GetSession',session_id:session.info.id})).session;
  assert.equal(continued.info.state,'done');
  assert(JSON.stringify(continued.messages).includes('Finished while desktop disconnected.'));
  console.log(JSON.stringify({officeContinuesWithoutDesktopConnection:true,reopenedSameSession:true,completedHistoryRestored:true}));
  await remote({type:'SaveCustomAgent',agent:{id:'mock-acp',name:'Office imported CLI',command:join(dirname(coreExe),process.platform==='win32'?'mock_acp.exe':'mock_acp'),args:['--external-history']}});
  const hiddenAgents=(await remote({type:'DetectAgents'})).agents.filter(a=>a.id!=='mock-acp').map(a=>a.id);
  const localPath=join(temp,'local-project');mkdirSync(localPath);
  const localSession=(await request({type:'CreateSession',project_path:localPath})).session.info.id;
  console.log(JSON.stringify({externalAgentRules:true,changedRulesDelivered:true,unchangedRulesNotRepeated:true}));
  await request({type:'CloseSpaceRuntime',space_id:profileId,connection_id:connection});
  const port = 5220, debug = 9465;
  // Reopening Henia keeps the saved profile, but has no live browser connection.
  await request({type:'CloseSpace',space_id:profileId});
  child(process.execPath, ['node_modules/vite/bin/vite.js', 'preview', '--port', String(port), '--strictPort', '--host', '127.0.0.1']);
  child('C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe', ['--headless=new', `--remote-debugging-port=${debug}`, `--user-data-dir=${join(temp, 'edge')}`, '--no-first-run', '--disable-gpu', 'about:blank']);
  await until(() => fetch(`http://127.0.0.1:${port}`).then((r) => r.ok), 'preview');
  const targets = await until(() => fetch(`http://127.0.0.1:${debug}/json`).then((r) => r.json()).then((xs) => xs.find((x) => x.type === 'page')), 'own browser');
  cdp = new WebSocket(targets.webSocketDebuggerUrl);
  await new Promise((ok) => { cdp.onopen = ok; });
  cdp.onmessage = ({ data }) => { const message = JSON.parse(data), p = cdpPending.get(message.id); if (p) { cdpPending.delete(message.id); message.error ? p.reject(Error(message.error.message)) : p.resolve(message.result); } };
  await send('Page.enable');
  await send('Emulation.setDeviceMetricsOverride', { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false });
  await send('Page.addScriptToEvaluateOnNewDocument', { source: `if(!new URLSearchParams(location.search).has('space')){localStorage.setItem('henia.activeSpace',${JSON.stringify(profileId)});localStorage.setItem('henia.projects',${JSON.stringify(JSON.stringify([localPath]))});localStorage.setItem(${JSON.stringify('henia.space.'+profileId+'.henia.agents.off')},${JSON.stringify(JSON.stringify(hiddenAgents))});}` });
  await send('Page.addScriptToEvaluateOnNewDocument',{source:`if(new URLSearchParams(location.search).has('testStartupTimeout')){const original=setTimeout;window.setTimeout=(fn,ms,...args)=>original(fn,ms===60000?300:ms,...args);}`});
  holdSessionReplies = true;
  await send('Page.navigate', { url: `http://127.0.0.1:${port}/?core=${encodeURIComponent(uiEndpoint)}` });
  await until(()=>heldReplies.length>0,'actual session response held by the test proxy');
  assert.equal(await evaluate(`(()=>{const f=document.querySelector('.space-runtime iframe'),state=document.querySelector('.space-runtime-state');return f.hidden&&!!state&&parseFloat(getComputedStyle(state.querySelector('.island')).borderRadius)>0&&!f.contentDocument.querySelector('.splash')&&!state.textContent.includes('%')&&state.textContent.includes('Загружаем сессии');})()`),true,'hello must not expose a loading client or fake progress');
  await shot('loading-sessions-island');
  holdSessionReplies = false;
  for(const release of heldReplies.splice(0))release();
  await until(() => evaluate(`!!document.querySelector('.space-runtime iframe')?.contentDocument?.querySelector('.comp textarea')`), 'full office composer');
  await until(() => evaluate(`!document.querySelector('.space-runtime iframe').hidden&&!document.querySelector('.space-runtime-state')`), 'cold-start workspace automatically restored');
  console.log(JSON.stringify({coldStartRestoresSavedWorkspace:true}));
  console.log(JSON.stringify({workspaceReadyAfterHistory:true,loadingIsland:true,noSyntheticPercentage:true}));
  await composerFits('initial hidden Office frame becomes visible without input');
  await evaluate(`(()=>{const f=document.querySelector('.space-runtime iframe');window.__officeFrameWidth=f.style.width;f.style.width='220px';})()`);
  await until(()=>evaluate(`document.querySelector('.space-runtime iframe').contentDocument.querySelector('.comp textarea').clientWidth<230`),'narrow Office viewport');
  await evaluate(`(()=>{const w=document.querySelector('.space-runtime iframe').contentWindow,e=w.document.querySelector('.comp textarea');Object.getOwnPropertyDescriptor(w.HTMLTextAreaElement.prototype,'value').set.call(e,'A restored draft must shrink after its Office viewport becomes wide again. '.repeat(3));e.dispatchEvent(new w.Event('input',{bubbles:true}));})()`);
  await composerFits('narrow restored draft');
  await evaluate(`document.querySelector('.space-runtime iframe').style.width=window.__officeFrameWidth`);
  await composerFits('wide viewport shrinks draft without typing');
  await evaluate(`(()=>{const w=document.querySelector('.space-runtime iframe').contentWindow,e=w.document.querySelector('.comp textarea');Object.getOwnPropertyDescriptor(w.HTMLTextAreaElement.prototype,'value').set.call(e,'');e.dispatchEvent(new w.Event('input',{bubbles:true}));})()`);
  await until(() => evaluate(`document.querySelector('.space-runtime iframe')?.contentDocument?.querySelector('.proj')?.textContent.includes('alpha')`), 'initial office folder');
  const result = await evaluate(`(()=>{
    const f=document.querySelector('.space-runtime iframe'),d=f.contentDocument,w=f.contentWindow;
    window.__officeOriginalFrame=f;
    const check=(v,s)=>{if(!v)throw Error(s)};
    check(JSON.parse(localStorage.getItem('henia.projects')).length===1,'local folders changed');
    const projects=JSON.parse(w.localStorage.getItem('henia.projects'));
    check(projects.length===2&&projects.every(p=>p.includes('projects')),'office projects missing');
    check(!d.querySelector('.space-switch'),'nested workspace selector');
    check(getComputedStyle(d.querySelector('.win-bar')).display==='none','duplicate window header');
    check(d.querySelector('.proj').textContent.includes('alpha'),'initial office folder');
    const r=f.getBoundingClientRect();check(r.width>500&&r.height>300,'office viewport too small: '+JSON.stringify(r.toJSON()));
    return {localFoldersPreserved:true,officeProjects:projects.length,fullComposer:true,width:Math.round(r.width),height:Math.round(r.height)};
  })()`);
  console.log(JSON.stringify(result));
  await send('Emulation.setDeviceMetricsOverride', { width: 1100, height: 720, deviceScaleFactor: 1, mobile: false });
  await until(()=>evaluate(`document.querySelector('.space-runtime iframe').contentWindow.innerWidth>1000&&document.querySelector('.space-runtime iframe').contentWindow.innerHeight>600`),'office viewport resize').catch(async()=>{throw Error(JSON.stringify(await evaluate(`(()=>{const f=document.querySelector('.space-runtime iframe');return {parent:[innerWidth,innerHeight],frame:f.getBoundingClientRect().toJSON(),child:[f.contentWindow.innerWidth,f.contentWindow.innerHeight]}})()`)))});
  console.log(JSON.stringify({officeViewportResizes:true,width:1100,height:720}));
  const immediateTheme=await evaluate(`(()=>{document.querySelector('.win-ctl [aria-label="Светлая тема"]').click();const d=document.querySelector('.space-runtime iframe').contentDocument;return {host:document.documentElement.dataset.theme,office:d.documentElement.dataset.theme,hostTransition:getComputedStyle(document.querySelector('.btn-start')).transitionDuration,officeTransition:d.defaultView.getComputedStyle(d.querySelector('.btn-start')).transitionDuration};})()`);
  assert.deepEqual(immediateTheme,{host:'light',office:'light',hostTransition:'0s',officeTransition:'0s'},'theme must apply to both documents synchronously without color transitions');
  console.log(JSON.stringify({synchronousThemePaint:true,...immediateTheme}));
  await until(()=>evaluate(`document.documentElement.dataset.theme==='light'&&document.querySelector('.space-runtime iframe').contentDocument.documentElement.dataset.theme==='light'`),'live office light theme').catch(async(error)=>{await shot('theme-regression');throw error;});
  await shot('office-light');
  await until(()=>evaluate(`!document.documentElement.hasAttribute('data-theme-changing')&&!document.querySelector('.space-runtime iframe').contentDocument.documentElement.hasAttribute('data-theme-changing')`),'hover transitions restored after theme switch');
  await evaluate(`document.querySelector('.win-ctl [aria-label="Тёмная тема"]').click()`);
  await until(()=>evaluate(`document.documentElement.dataset.theme==='dark'&&document.querySelector('.space-runtime iframe').contentDocument.documentElement.dataset.theme==='dark'`),'live office dark theme');
  await shot('office-dark');
  await evaluate(`document.querySelector('.space-runtime iframe').contentDocument.querySelector('.win-ctl [aria-label="Светлая тема"]').click()`);
  await until(()=>evaluate(`document.documentElement.dataset.theme==='light'`),'office theme change reaches the host');
  await evaluate(`document.querySelector('.win-ctl [aria-label="Тёмная тема"]').click()`);
  await until(()=>evaluate(`document.querySelector('.space-runtime iframe').contentDocument.documentElement.dataset.theme==='dark'`),'office returns to dark');
  console.log(JSON.stringify({liveThemeBothDirections:true,sameFrame:true}));
  await evaluate(`(()=>{window.__themeChanges=[];window.__themeObserver=new MutationObserver(records=>window.__themeChanges.push(...records));window.__themeObserver.observe(document.documentElement,{attributes:true,attributeFilter:['data-theme']});const button=document.querySelector('.win-ctl [aria-label="Светлая тема"]');button.click();button.click();button.click();})()`);
  await until(()=>evaluate(`document.documentElement.dataset.theme==='light'&&document.querySelector('.space-runtime iframe').contentDocument.documentElement.dataset.theme==='light'&&!document.documentElement.hasAttribute('data-theme-changing')&&!document.querySelector('.space-runtime iframe').contentDocument.documentElement.hasAttribute('data-theme-changing')&&!!document.querySelector('.space-runtime iframe').contentDocument.querySelector('.win-ctl [aria-label="Тёмная тема"]')`),'rapid theme changes settle without frame echoes');
  assert.equal(await evaluate(`window.__themeObserver.disconnect();window.__themeChanges.length`),3,'host messages must not replay old theme changes');
  await evaluate(`document.querySelector('.win-ctl [aria-label="Тёмная тема"]').click()`);
  console.log(JSON.stringify({rapidThemeChangesNoReplay:true}));
  await until(()=>evaluate(`!!document.querySelector('.space-runtime iframe').contentDocument.querySelector('.platform-sessions .ses')`),'platform history before folding');
  await evaluate(`document.querySelector('.space-runtime iframe').contentDocument.querySelector('.platform-sessions > .grp').click()`);
  assert.equal(await evaluate(`!document.querySelector('.space-runtime iframe').contentDocument.querySelector('.platform-sessions .ses')`),true);
  await shot('platform-sessions-collapsed');
  await until(()=>evaluate(`Object.values(JSON.parse(document.querySelector('.space-runtime iframe').contentWindow.localStorage.getItem('henia.workspace.main')).collapsedPlatformSessions).includes(true)`),'platform fold preference persisted');
  await evaluate(`document.querySelector('.space-runtime iframe').contentDocument.querySelector('.platform-sessions > .grp').click()`);
  await until(()=>evaluate(`!!document.querySelector('.space-runtime iframe').contentDocument.querySelector('.platform-sessions .ses')`),'platform history expanded');
  await shot('platform-sessions-expanded');
  console.log(JSON.stringify({platformSessionsFold:true,foldChoicePersisted:true}));
  await evaluate(`(()=>{const f=document.querySelector('.space-runtime iframe'),q=new URL(f.src).searchParams;f.contentWindow.postMessage({h:'henia.space.v1',space_id:q.get('space'),channel:q.get('channel'),type:'update',view:{status:{state:'ready',version:'9.9.9',notes:'Test',pub_date:null},current:'0.1.8',channel:'stable',auto:true,last_check:null,portable:true,ready:{version:'9.9.9',notes:'Test',pub_date:null}}},location.origin)})()`);
  await until(()=>evaluate(`document.querySelector('.space-runtime iframe').contentDocument.querySelector('.nav-update')?.textContent.includes('9.9.9')`),'desktop update notice in office sidebar');
  console.log(JSON.stringify({desktopUpdateVisibleInOfficeSidebar:true}));
  const attachOffice = async(name)=>evaluate(`(()=>{const w=document.querySelector('.space-runtime iframe').contentWindow,d=w.document,input=d.querySelector('.comp-wrap input[type=file]'),files=new w.DataTransfer(),bytes=Uint8Array.from(atob('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII='),c=>c.charCodeAt(0));files.items.add(new w.File([bytes],${JSON.stringify(name)},{type:'image/png'}));input.files=files.files;input.dispatchEvent(new w.Event('change',{bubbles:true}));})()`);
  holdAttachmentReplies=true;
  const beforeAttachments=attachmentRequests;
  await attachOffice('first.png');
  await until(()=>attachmentRequests>beforeAttachments,'first upload reaches Office transport');
  await evaluate(`document.querySelector('.space-runtime iframe').contentDocument.querySelector('.comp-chips button[aria-label="Убрать first.png"]').click()`);
  holdAttachmentReplies=false;
  await attachOffice('second.png');
  await until(()=>evaluate(`!!document.querySelector('.space-runtime iframe').contentDocument.querySelector('.comp-chips [aria-label="second.png"] img')`),'second attachment completes after cancelled upload');
  rejectMessage=true;
  await evaluate(`(()=>{const w=document.querySelector('.space-runtime iframe').contentWindow,e=w.document.querySelector('.comp textarea');Object.getOwnPropertyDescriptor(w.HTMLTextAreaElement.prototype,'value').set.call(e,'Keep this Office draft');e.dispatchEvent(new w.Event('input',{bubbles:true}));})()`);
  await until(()=>evaluate(`!document.querySelector('.space-runtime iframe').contentDocument.querySelector('.comp .rt .btn-primary').disabled`),'failure test send enabled');
  await evaluate(`document.querySelector('.space-runtime iframe').contentDocument.querySelector('.comp .rt .btn-primary').click()`);
  await until(()=>evaluate(`document.querySelector('.space-runtime iframe').contentDocument.body.textContent.includes('Delivery rejected by test core')`),'Office delivery failure visible');
  assert.equal(await evaluate(`document.querySelector('.space-runtime iframe').contentDocument.querySelector('.comp textarea').value`),'Keep this Office draft');
  assert.equal(await evaluate(`document.querySelector('.space-runtime iframe').contentDocument.querySelector('.comp-chips').textContent.includes('second.png')`),true);
  rejectMessage=false;
  await evaluate(`document.querySelector('.space-runtime iframe').contentDocument.querySelector('.comp-chips button[aria-label="Убрать second.png"]').click()`);
  console.log(JSON.stringify({cancelledUploadDoesNotBlockNext:true,failedOfficeSendPreservesDraftAndAttachment:true}));
  await evaluate(`(()=>{const d=document.querySelector('.space-runtime iframe').contentDocument;const e=d.querySelector('.comp textarea');const set=Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,'value').set;set.call(e,'Office transport question');e.dispatchEvent(new Event('input',{bubbles:true}));})()`);
  await until(()=>evaluate(`!document.querySelector('.space-runtime iframe').contentDocument.querySelector('.comp .rt .btn-primary').disabled`),'send enabled');
  await evaluate(`document.querySelector('.space-runtime iframe').contentDocument.querySelector('.comp .rt .btn-primary').click()`);
  await until(()=>evaluate(`document.querySelector('.space-runtime iframe').contentDocument.querySelector('.feed').textContent.includes('Office transport reply.')`),'office streamed reply');
  assert(providerRequests.some((r)=>r.messages.some((m)=>typeof m.content==='string'&&m.content.includes('Production branch: main.'))));
  console.log(JSON.stringify({officeMessage:true,streamedReply:true,workspaceRulesInRequest:true}));
  disconnectMessageReply=true;
  await evaluate(`window.__officeBeforeHostLossDoc=document.querySelector('.space-runtime iframe').contentDocument`);
  await evaluate(`(()=>{const w=document.querySelector('.space-runtime iframe').contentWindow,e=w.document.querySelector('.comp textarea');Object.getOwnPropertyDescriptor(w.HTMLTextAreaElement.prototype,'value').set.call(e,'Delivered before host disconnect');e.dispatchEvent(new w.Event('input',{bubbles:true}));})()`);
  await until(()=>evaluate(`!document.querySelector('.space-runtime iframe').contentDocument.querySelector('.comp .rt .btn-primary').disabled`),'disconnect test send enabled');
  await evaluate(`document.querySelector('.space-runtime iframe').contentDocument.querySelector('.comp .rt .btn-primary').click()`);
  await until(()=>!disconnectMessageReply,'message accepted before losing host response');
  await until(()=>evaluate(`(()=>{const f=document.querySelector('.space-runtime iframe'),d=f?.contentDocument;return !f?.hidden&&d?.querySelector('.feed')?.textContent.includes('Delivered before host disconnect')&&(d.querySelector('.feed').textContent.match(/Office transport reply\./g)||[]).length===2;})()`),'host reconnect restores the delivered message and reply automatically');
  assert.equal(providerRequests.filter(r=>r.messages.at(-1)?.content==='Delivered before host disconnect').length,1,'reconnect must not resend the accepted prompt');
  assert.equal(await evaluate(`document.querySelector('.space-runtime iframe').contentDocument.querySelector('.comp textarea').value`),'Delivered before host disconnect','lost acknowledgment must preserve the draft');
  assert.equal(await evaluate(`document.querySelector('.space-runtime iframe').contentDocument===window.__officeBeforeHostLossDoc`),true,'reconnect must preserve the frame, including phone drafts stored only in its memory');
  console.log(JSON.stringify({hostReconnectRestoresOfficeChat:true,deliveredPromptNotResent:true,lostAcknowledgmentDraftPreserved:true}));
  await evaluate(`(()=>{const w=document.querySelector('.space-runtime iframe').contentWindow,e=w.document.querySelector('.comp textarea');Object.getOwnPropertyDescriptor(w.HTMLTextAreaElement.prototype,'value').set.call(e,'Office document question');e.dispatchEvent(new w.Event('input',{bubbles:true}));})()`);
  await until(()=>evaluate(`!document.querySelector('.space-runtime iframe').contentDocument.querySelector('.comp .rt .btn-primary').disabled`),'document question enabled');
  await evaluate(`document.querySelector('.space-runtime iframe').contentDocument.querySelector('.comp .rt .btn-primary').click()`);
  await until(()=>evaluate(`[...document.querySelector('.space-runtime iframe').contentDocument.querySelectorAll('.feed .tool-h')].some(e=>e.textContent.includes('docs/MOBILE-APP.md'))`),'document result card in the answer');
  await evaluate(`[...document.querySelector('.space-runtime iframe').contentDocument.querySelectorAll('.feed .tool-h')].find(e=>e.textContent.includes('docs/MOBILE-APP.md')).click()`);
  await until(()=>evaluate(`document.querySelector('.space-runtime iframe').contentDocument.querySelector('.doc-markdown')?.textContent.includes('Read from the authenticated Office bridge.')`),'real Office document opens in sidebar');
  await evaluate(`document.querySelector('.space-runtime iframe').contentDocument.querySelector('[role=tab][aria-label="Файлы"]').click()`);
  await until(()=>evaluate(`document.querySelector('.space-runtime iframe').contentDocument.querySelector('.fx-tree')?.textContent.includes('docs')`),'real Office file tree');
  assert.equal(await evaluate(`document.querySelector('.space-runtime iframe').contentDocument.querySelector('.fx-tree').textContent.includes('.env')`),false);
  console.log(JSON.stringify({officeDocumentResultCard:true,officeDocumentReadThroughBridge:true,officeProjectTree:true,privateFilesHidden:true}));
  await evaluate(`document.querySelector('.space-runtime iframe').contentDocument.querySelector('.btn-start').click()`);
  await until(()=>evaluate(`document.querySelector('.space-runtime iframe').contentDocument.querySelector('.engine-chip')?.textContent.includes('Office imported CLI')`),'ordinary new session picks the office CLI');
  await until(()=>evaluate(`document.querySelector('.space-runtime iframe').contentDocument.querySelector('.comp-opts')?.textContent.includes('Fast')`),'new CLI model ready');
  await evaluate(`(()=>{const d=document.querySelector('.space-runtime iframe').contentDocument,e=d.querySelector('.comp textarea');Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,'value').set.call(e,'hello');e.dispatchEvent(new Event('input',{bubbles:true}));})()`);
  await until(()=>evaluate(`!document.querySelector('.space-runtime iframe').contentDocument.querySelector('.comp .rt .btn-primary').disabled`),'new CLI send enabled');
  await evaluate(`document.querySelector('.space-runtime iframe').contentDocument.querySelector('.comp .rt .btn-primary').click()`);
  await until(()=>evaluate(`document.querySelector('.space-runtime iframe').contentDocument.querySelector('.feed').textContent.includes('Hello there.')`),'ordinary new CLI answers');
  await shot('new-chat');
  console.log(JSON.stringify({ordinaryNewSessionUsesCli:true,cliModelReady:true,cliAnswerInNormalChat:true}));
  await evaluate(`document.querySelector('.space-runtime iframe').contentDocument.querySelector('.proj').click()`);
  await until(() => evaluate(`!!document.querySelector('.space-runtime iframe').contentDocument.querySelector('[role="menu"]')`), 'project menu');
  await evaluate(`(()=>{const d=document.querySelector('.space-runtime iframe').contentDocument;[...d.querySelectorAll('[role="menuitemradio"]')].find(e=>e.textContent.includes('beta')).click()})()`);
  await until(() => evaluate(`document.querySelector('.space-runtime iframe').contentDocument.querySelector('.proj').textContent.includes('beta')`), 'folder switch');
  console.log(JSON.stringify({ officeFolderSwitch: true }));
  if(adapter==='web_platform'){
    await evaluate(`document.querySelector('.space-runtime iframe').contentDocument.querySelector('.proj').click()`);
    await evaluate(`(()=>{const d=document.querySelector('.space-runtime iframe').contentDocument;[...d.querySelectorAll('[role="menuitemradio"]')].find(e=>e.textContent.includes('alpha')).click()})()`);
    await until(()=>evaluate(`[...document.querySelector('.space-runtime iframe').contentDocument.querySelectorAll('.ses')].some(e=>e.textContent.includes('Existing office conversation'))`),'existing platform history');
    await evaluate(`[...document.querySelector('.space-runtime iframe').contentDocument.querySelectorAll('.ses')].find(e=>e.textContent.includes('Existing office conversation')).click()`);
    await until(()=>evaluate(`document.querySelector('.space-runtime iframe')?.contentDocument?.querySelector('.feed')?.textContent.includes('Original answer.')`),'open platform history in normal chat');
    const imported=await evaluate(`(()=>{const f=document.querySelector('.space-runtime iframe'),d=f.contentDocument;return {sameFrame:f===window.__officeOriginalFrame,normalComposer:!!d.querySelector('.comp textarea'),noTerminal:!document.querySelector('.office-terminal')&&!d.querySelector('.office-terminal'),oneEntry:[...d.querySelectorAll('.ses')].filter(e=>e.textContent.includes('Existing office conversation')).length,oldUser:d.querySelector('.feed').textContent.includes('Original question')};})()`);
    assert.deepEqual(imported,{sameFrame:true,normalComposer:true,noTerminal:true,oneEntry:1,oldUser:true});
    await shot('imported-chat');
    await evaluate(`(()=>{const d=document.querySelector('.space-runtime iframe').contentDocument,e=d.querySelector('.comp textarea');Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,'value').set.call(e,'hello');e.dispatchEvent(new Event('input',{bubbles:true}));})()`);
    await until(()=>evaluate(`!document.querySelector('.space-runtime iframe').contentDocument.querySelector('.comp .rt .btn-primary').disabled`),'imported CLI send enabled');
    await evaluate(`document.querySelector('.space-runtime iframe').contentDocument.querySelector('.comp .rt .btn-primary').click()`);
    await until(()=>evaluate(`document.querySelector('.space-runtime iframe').contentDocument.querySelector('.feed').textContent.includes('Hello there.')`),'continue the imported conversation');
    assert.deepEqual((await request({type:'ListSessions'})).sessions.map(s=>s.id),[localSession]);
    console.log(JSON.stringify({existingHistoryGroupedWithProject:true,openedExistingConversation:true,noLocalSessionsCreated:true,...imported,continuedInNormalChat:true}));
  }
  await evaluate(`document.querySelector('.space-choice').click()`);
  await until(()=>evaluate(`!!document.querySelector('[role="menu"] [role="menuitemradio"]')`),'styled workspace menu');
  await shot('workspace-menu');
  const menu=await evaluate(`(()=>{const rows=[...document.querySelectorAll('[role="menu"] [role="menuitemradio"]')];const selected=rows.find(e=>e.getAttribute('aria-checked')==='true');const result={styled:!!document.querySelector('.menu'),nativeSelect:!!document.querySelector('.space-select select'),choices:rows.length};selected.click();return result;})()`);
  assert.deepEqual(menu,{styled:true,nativeSelect:false,choices:2});
  assert.equal(await evaluate(`document.querySelector('.space-runtime iframe')===window.__officeOriginalFrame`),true);
  console.log(JSON.stringify({styledWorkspaceMenu:true,currentWorkspaceSelectionPreservesChat:true}));
  const choice=async(name)=>{await evaluate(`document.querySelector('.space-choice').click()`);await until(()=>evaluate(`!!document.querySelector('[role="menu"] [role="menuitemradio"]')`),'workspace menu');await evaluate(`[...document.querySelectorAll('[role="menu"] [role="menuitemradio"]')].find(e=>e.textContent.includes(${JSON.stringify(name)})).click()`)};
  const headerGeometry=()=>evaluate(`(()=>{const e=document.querySelector('.space-choice'),a=e.querySelector('.space-select-arrow'),r=e.getBoundingClientRect(),i=a.getBoundingClientRect();return {one:document.querySelectorAll('.space-choice').length===1,inHeader:!!e.closest('.win-bar'),top:r.top,arrowInside:i.left>=r.left&&i.right<=r.right};})()`);
  const officeHeader=await headerGeometry();assert(officeHeader.one&&officeHeader.inHeader&&officeHeader.top>=4&&officeHeader.arrowInside);
  const officeGeometry=await evaluate(`(()=>{const f=document.querySelector('.space-runtime iframe'),o=f.getBoundingClientRect(),d=f.contentDocument;return Object.fromEntries(['.side','.main','.proj'].map(s=>{const r=d.querySelector(s).getBoundingClientRect();return [s,{x:o.x+r.x,y:o.y+r.y,height:r.height,...(s!=='.main'?{width:r.width}:{})}]}));})()`);
  await choice('Локально');
  await until(()=>evaluate(`!!document.querySelector('.workspace-view:not([hidden]) .comp textarea')`),'local composer');
  const localGeometry=await evaluate(`Object.fromEntries(['.side','.main','.proj'].map(s=>{const r=document.querySelector('.workspace-view:not([hidden]) '+s).getBoundingClientRect();return [s,{x:r.x,y:r.y,height:r.height,...(s!=='.main'?{width:r.width}:{})}]}))`);
  assert.deepEqual(officeGeometry,localGeometry,'workspace island positions must stay identical');
  await evaluate(`document.querySelector('.win-ctl [aria-label="Светлая тема"]').click()`);
  await until(()=>evaluate(`document.querySelector('.space-runtime iframe').contentDocument.documentElement.dataset.theme==='light'`),'hidden office receives local theme');
  console.log(JSON.stringify({workspaceGeometryStable:true,officeGeometry,localGeometry,hiddenOfficeThemeSync:true}));
  await evaluate(`(()=>{const e=document.querySelector('.workspace-view:not([hidden]) .comp textarea');window.__localOriginalComposer=e;Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,'value').set.call(e,'Local draft survives switching');e.dispatchEvent(new Event('input',{bubbles:true}));const input=document.querySelector('.workspace-view:not([hidden]) .comp input[type=file]');const files=new DataTransfer();files.items.add(new File([Uint8Array.from(atob((()=>{const c=document.createElement('canvas');c.width=c.height=48;const x=c.getContext('2d');x.fillStyle='#e1b04f';x.fillRect(0,0,48,48);return c.toDataURL('image/png').split(',')[1]})()),c=>c.charCodeAt(0))],'workspace-draft.png',{type:'image/png'}));input.files=files.files;input.dispatchEvent(new Event('change',{bubbles:true}));})()`);
  await until(()=>evaluate(`Object.values(JSON.parse(localStorage.getItem('henia.workspace.main')??'{}').attachments??{}).some(files=>files.some(f=>f.name==='workspace-draft.png'))`),'attachment saved in draft');
  await shot('local-workspace');
  const localHeader=await headerGeometry();assert(localHeader.one&&localHeader.inHeader&&localHeader.top>=4&&localHeader.arrowInside);
  console.log(JSON.stringify({consistentHeaderPlacement:true,localHeader,officeHeader}));
  await choice('Office build test');
  await until(()=>evaluate(`document.querySelector('.space-runtime iframe')===window.__officeOriginalFrame&&!document.querySelector('.space-runtime').closest('[hidden]')`),'office frame restored');
  assert.equal(await evaluate(`document.querySelector('.space-runtime iframe').contentDocument.querySelector('.feed').textContent.includes('Original answer.')`),true);
  await choice('Локально');
  const preserved=await evaluate(`(()=>{const e=document.querySelector('.workspace-view:not([hidden]) .comp textarea');return {sameComposer:e===window.__localOriginalComposer,text:e.value,attachment:document.querySelector('.workspace-view:not([hidden]) .comp').textContent.includes('workspace-draft.png')};})()`);
  assert.deepEqual(preserved,{sameComposer:true,text:'Local draft survives switching',attachment:true});
  console.log(JSON.stringify({workspaceRoundTrip:true,sameOfficeFrame:true,...preserved}));
  // Keep the old Office document cached while creating a fresh client, as after an update.
  projectsUnavailable = true;
  await send('Page.reload');
  await until(()=>evaluate(`!!document.querySelector('.space-runtime-state[role=alert] .btn-primary')`),'styled workspace recovery state');
  assert.equal(await evaluate(`(()=>{const state=document.querySelector('.space-runtime-state'),button=state.querySelector('.btn-primary'),r=button.getBoundingClientRect(),box=state.getBoundingClientRect();return document.querySelector('.space-runtime iframe').hidden&&Math.abs(r.x+r.width/2-(box.x+box.width/2))<4&&r.height>=48&&!!state.querySelector('h2')&&!!state.querySelector('p')&&button.contains(document.elementFromPoint(r.x+r.width/2,r.y+r.height/2));})()`),true);
  await shot('connection-recovery');
  projectsUnavailable = false;
  await evaluate(`document.querySelector('.space-runtime-state .btn-primary').click()`);
  await until(()=>evaluate(`!document.querySelector('.space-runtime-state')&&!!document.querySelector('.space-runtime iframe')?.contentDocument?.querySelector('.comp textarea')`),'recovery CTA opens a fresh workspace client');
  await composerFits('reconnect restores composer before typing or switching workspaces');
  await choice('Локально');
  await until(()=>evaluate(`!!document.querySelector('.workspace-view:not([hidden]) .comp textarea')`),'local chat after recovery');
  console.log(JSON.stringify({styledRecoveryCta:true,retryRestoresChat:true}));
  holdSessionReplies = true;
  await send('Page.navigate',{url:`http://127.0.0.1:${port}/?core=${encodeURIComponent(uiEndpoint)}&testStartupTimeout=1`});
  await until(()=>evaluate(`!!document.querySelector('.space-runtime-state[role=alert]')`),'unanswered startup request becomes a recoverable error');
  assert.equal(await evaluate(`!!document.querySelector('.space-runtime-state .btn-primary')&&document.querySelector('.space-runtime iframe').hidden&&!document.querySelector('.space-runtime iframe').contentDocument.querySelector('.splash')`),true);
  for(const release of heldReplies.splice(0))release();
  await delay(100);
  assert.equal(await evaluate(`!!document.querySelector('.space-runtime-state[role=alert]')`),true,'late reply must not overwrite the startup failure');
  holdSessionReplies = false;
  await evaluate(`document.querySelector('.space-runtime-state .btn-primary').click()`);
  await until(()=>evaluate(`!document.querySelector('.space-runtime-state')&&!document.querySelector('.space-runtime iframe').hidden`),'retry after startup timeout');
  await composerFits('startup timeout retry restores composer without input');
  console.log(JSON.stringify({startupTimeoutRecoverable:true,lateReplyDoesNotHideError:true}));
  await choice('Локально');
  const localProvider=(await request({type:'SaveProvider',provider:{id:null,name:'Local fixture',kind:'openai_compatible',base_url:origin+'/v1',api_key:'test-only',role:'chat'}})).provider;
  await request({type:'SetModel',session_id:localSession,provider_id:localProvider.id,model:'office-test-model'});
  for (const text of ['Navigation first\n'+'Long message line\n'.repeat(80), 'Navigation second']) {
    await request({type:'SendMessage',session_id:localSession,text});
    await until(async()=>{const s=(await request({type:'GetSession',session_id:localSession})).session;return s.info.state==='done'&&s.messages.some(m=>m.role==='user'&&m.text===text)&&s.messages.at(-1)?.role==='assistant';},'navigation fixture answer');
  }
  for(const workspace of ['Локально','Office build test']) {
    await choice(workspace);
    const doc=workspace==='Локально'?'document':`document.querySelector('.space-runtime iframe').contentDocument`;
    await evaluate(`${doc}.querySelector('.rp .tabs>button:last-child')?.click()`);
    await until(()=>evaluate(`${doc}.querySelectorAll('.message-nav-list button').length>=2`),'message navigation in '+workspace);
    await until(()=>evaluate(`${doc}.querySelectorAll('.message-time').length>=4`),'message timestamp rendering');
    assert.equal(await evaluate(`(()=>{const d=${doc},e=d.querySelector('.message-nav-list button'),r=e.getBoundingClientRect();return e.contains(d.elementFromPoint(r.x+r.width/2,r.y+r.height/2));})()`),true,'message navigation is reachable');
    await evaluate(`${doc}.querySelector('.message-nav-list button').click()`);
    const navigation = await evaluate(`(()=>{const d=${doc},feed=d.querySelector('.feed'),target=d.querySelector('.msg-u-wrap').closest('[data-mid]'),times=[...d.querySelectorAll('.message-time')];return {offset:target.getBoundingClientRect().top-feed.getBoundingClientRect().top,times:times.map(e=>({date:e.dateTime,text:e.textContent}))};})()`);
    console.log(JSON.stringify({workspace,navigation}));
    await shot('navigation-check');
    assert(navigation.offset>=-1&&navigation.offset<=17);
    assert(navigation.times.length>=4);
    assert(navigation.times.every(e=>e.date&&e.text.includes(String(new Date(e.date).getFullYear()))));
    await evaluate(`${doc}.querySelector('.message-nav-list button').dispatchEvent(new MouseEvent('mouseover',{bubbles:true}))`);
    await until(()=>evaluate(`!!${doc}.querySelector('.message-nav-preview')`),'message preview');
    await shot(workspace==='Локально'?'message-nav-local':'message-nav-office');
    await evaluate(`${doc}.querySelector('.jump').click()`);
    console.log(JSON.stringify({messageNavigation:workspace,preview:true,messageDates:true,jumpToMessage:true}));
  }
  await choice('Локально');
  const childSession=(await request({type:'CreateSession',project_path:localPath,parent_id:localSession})).session.info.id;
  await until(()=>evaluate(`!!document.querySelector('[data-sid="${childSession}"]')`),'nested session');
  await evaluate(`document.querySelector('.ses-fold').click()`);
  assert.equal(await evaluate(`!document.querySelector('[data-sid="${childSession}"]')&&document.querySelector('.ses-fold').getAttribute('aria-expanded')==='false'`),true);
  await shot('subsessions-collapsed');
  await evaluate(`document.querySelector('.ses-fold').click()`);
  await until(()=>evaluate(`!!document.querySelector('[data-sid="${childSession}"]')`),'expand subsessions');
  await shot('subsessions-expanded');
  console.log(JSON.stringify({subsessionsCollapseExpand:true}));
  const emptyLocal=join(temp,'empty-local'),emptyOffice=join(office,'projects','empty-office');
  mkdirSync(emptyLocal);mkdirSync(emptyOffice);
  for(const [workspace,path] of [['Office build test',emptyOffice],['Локально',emptyLocal]]){
    await choice(workspace);
    const doc=workspace==='Локально'?'document':`document.querySelector('.space-runtime iframe').contentDocument`;
    await evaluate(`(()=>{const d=${doc};d.defaultView.prompt=()=>${JSON.stringify(path)};d.querySelector('.proj').click();})()`);
    await until(()=>evaluate(`!!${doc}.querySelector('[role=menu]')`),'project menu for empty workspace');
    await evaluate(`[...${doc}.querySelectorAll('[role=menuitem]')].find(e=>e.textContent.includes('Открыть папку')).click()`);
    await until(()=>evaluate(`!!${doc}.querySelector('.workspace-start-create')`),'workspace start CTA');
    const landing=await evaluate(`(()=>{const d=${doc},r=d.querySelector('.workspace-start-create').getBoundingClientRect();return {noComposer:!d.querySelector('.comp'),noFeed:!d.querySelector('.feed'),noPanel:!d.querySelector('.rp'),cta:!d.querySelector('.workspace-start-create').disabled,large:r.width>=220&&r.height>=48};})()`);
    assert.deepEqual(landing,{noComposer:true,noFeed:true,noPanel:true,cta:true,large:true});
    await shot(workspace==='Локально'?'start-local':'start-office');
    await send('Emulation.setDeviceMetricsOverride',{width:390,height:844,deviceScaleFactor:1,mobile:true});
    await until(()=>evaluate(`(()=>{const d=${doc},e=d.querySelector('.workspace-start-create'),r=e.getBoundingClientRect();return r.width>0&&r.left>=0&&r.right<=d.defaultView.innerWidth&&r.top>=0&&r.bottom<=d.defaultView.innerHeight&&e.contains(d.elementFromPoint(r.x+r.width/2,r.y+r.height/2));})()`),'mobile start CTA visible and reachable');
    assert.equal(await evaluate(`(()=>{const r=${doc}.querySelector('.workspace-start-back button').getBoundingClientRect();return r.width>=44&&r.height>=44;})()`),true,'mobile back button must have a touch-sized target');
    await shot(workspace==='Локально'?'start-mobile-local':'start-mobile-office');
    await send('Emulation.setDeviceMetricsOverride',{width:1100,height:720,deviceScaleFactor:1,mobile:false});
    await evaluate(`${doc}.querySelector('.workspace-start-create').click()`);
    await until(()=>evaluate(`!!${doc}.querySelector('.comp textarea')&&!${doc}.querySelector('.workspace-start')`),'CTA opens a new session');
    console.log(JSON.stringify({workspaceStart:workspace,...landing,createdSession:true}));
  }
  await evaluate(`document.querySelector('[aria-label="Добавить пространство"]').click()`);
  await until(()=>evaluate(`!!document.querySelector('.modal')`),'new connection form');
  const input=async(selector,value)=>evaluate(`(()=>{const e=document.querySelector(${JSON.stringify(selector)});Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(e,${JSON.stringify(value)});e.dispatchEvent(new Event('input',{bubbles:true}));})()`);
  assert.equal(await evaluate(`document.querySelector('.modal select option:checked').textContent`),'Веб-платформа');
  await input('.modal label > input','Fresh workspace');
  await input('.modal .space-url input',origin);
  await evaluate(`document.querySelector('.modal-f .btn-primary').click()`);
  await until(()=>evaluate(`!!document.querySelector('.space-connection-modal .space-browser img')`),'wide login browser').catch(async(error)=>{
    await shot('connection-error');
    console.error(await evaluate(`document.body.innerText`));
    throw error;
  });
  await until(()=>evaluate(`document.querySelector('.space-browser img').naturalWidth===1280`),'desktop browser viewport');
  const setup=await evaluate(`(()=>{const m=document.querySelector('.space-connection-modal').getBoundingClientRect(),i=document.querySelector('.space-browser img');return {wide:m.width>=900,desktopWidth:i.naturalWidth,desktopHeight:i.naturalHeight,noTerminal:!document.querySelector('.office-terminal')};})()`);
  assert.deepEqual(setup,{wide:true,desktopWidth:1280,desktopHeight:800,noTerminal:true});
  await shot('connection-new-profile');
  await evaluate(`[...document.querySelectorAll('.space-connection-form button')].find(e=>e.textContent.includes('Проверить вход')).click()`);
  await until(()=>evaluate(`document.querySelector('.space-connection-form [role=status]').textContent.includes('проверен')`),'browser access checked');
  assert.equal(await evaluate(`!!document.querySelector('.space-connection-modal')&&!document.querySelector('.office-terminal')`),true,'browser sign-in must not finish chat setup');
  const fresh=(await request({type:'ListSpaces'})).spaces.find(s=>s.name==='Fresh workspace');
  assert(fresh&&!fresh.runtime_url);
  await evaluate(`localStorage.setItem(${JSON.stringify('henia.space.'+fresh.id+'.henia.agents.off')},${JSON.stringify(JSON.stringify(hiddenAgents))})`);
  assert.equal(await evaluate(`!![...document.querySelectorAll('.space-runtime-step > button')].find(e=>e.textContent.includes('автоматически'))`),true);
  await evaluate(`document.querySelector('.space-runtime-step > button').click()`);
  await until(()=>evaluate(`document.querySelector('.space-runtime-step [role=alert]')?.textContent.includes('41871')`),'automatic connection reports missing published bridge');
  assert.equal(await evaluate(`!!document.querySelector('.space-connection-modal')&&!document.querySelector('.workspace-view:not([hidden]) .space-runtime iframe')`),true);
  await evaluate(`document.querySelector('.space-runtime-step details').open=true`);
  await input('.space-runtime-step .space-url input',bridgeUrl);
  await input('.space-runtime-step input[type=password]',token);
  await evaluate(`document.querySelector('.space-runtime-step details .btn-primary').click()`);
  await until(()=>evaluate(`!document.querySelector('.space-connection-modal')&&!!document.querySelector('.workspace-view:not([hidden]) .space-runtime iframe')?.contentDocument?.querySelector('.comp textarea')`),'fresh workspace chat');
  assert.equal((await request({type:'ListSpaces'})).spaces.find(s=>s.id===fresh.id).adapter,'web_platform');
  console.log(JSON.stringify({newProfileSetup:true,...setup,browserSignInDoesNotCompleteChat:true,protectedServiceEnablesNormalChat:true}));
  await request({type:'DeleteSpace',space_id:fresh.id});
} finally {
  if (socket?.readyState === 1 && profileId) await request({ type: 'DeleteSpace', space_id: profileId }).catch(() => {});
  socket?.close();
  if (cdp?.readyState === 1) await send('Browser.close').catch(() => {});
  cdp?.close();
  platform.closeAllConnections(); platform.close();
  if(uiProxy){for(const client of uiProxy.clients)client.terminate();uiProxy.close();}
  for (const process of children.reverse()) if (process.pid && process.exitCode === null) spawnSync('taskkill', ['/PID', String(process.pid), '/T', '/F'], { stdio: 'ignore', windowsHide: true });
  if (dirname(temp) === tmpdir() && basename(temp).startsWith('henia-office-build-')) try { rmSync(temp, { recursive: true, force: true }); } catch { /* Windows may release the owned test profile later. */ }
}

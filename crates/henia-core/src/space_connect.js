// Runs only after the user chooses automatic connection in the signed-in platform.
// The temporary project owns its terminal. Existing project terminals are never opened.
(async () => {
  if (location.origin !== __WORKSPACE_ORIGIN__) throw Error('Sign in to the workspace first.');
  const updateReady = __UPDATE_READY__;
  // null, "idle" or "force": replace the running module with the prepared one.
  const restart = __RESTART__;
  const absoluteDeadline = performance.now() + (restart ? 95000 : updateReady ? 45000 : 23000);
  const deadline = absoluteDeadline - (updateReady ? 6000 : 0);
  const budget = (limit = 5000) => {
    const left = deadline - performance.now();
    if (left <= 0) throw Error('The Office connection attempt timed out. Retry the connection.');
    return Math.max(1, Math.min(limit, Math.floor(left)));
  };
  const api = async (method, path, body, cleanup = false) => {
    let response;
    try { response = await fetch(path, { method, credentials: 'same-origin', signal: AbortSignal.timeout(cleanup ? (updateReady ? Math.max(1, Math.min(2000, Math.floor(absoluteDeadline - performance.now()))) : 2000) : budget()), headers: { 'X-WP': '1', 'Content-Type':'application/json' }, ...(body && { body: JSON.stringify(body) }) }); }
    catch { throw Error(cleanup ? 'The platform did not confirm cleanup of the connection terminal.' : path === '/api/stands' ? 'The workspace platform did not answer while checking published ports.' : 'The workspace platform did not answer while preparing the isolated connection terminal.'); }
    if (!response.ok) throw Error('Workspace connection request failed (' + response.status + ').');
    return response.status === 204 ? null : response.json();
  };
  const stands = await api('GET', '/api/stands');
  if (!Array.isArray(stands)) throw Error('This platform does not support automatic connection.');
  const candidates = stands.filter(s => Number(s.cport) === 41871 && typeof s.url === 'string');
  if (candidates.length !== 1) throw Error('Publish the installed Henia bridge on platform port 41871 first.');
  const url = new URL(candidates[0].url);
  if (url.protocol === 'http:' && !['localhost', '127.0.0.1'].includes(url.hostname)) url.protocol = 'https:';
  if (url.protocol !== 'https:' && !(url.protocol === 'http:' && ['localhost', '127.0.0.1'].includes(url.hostname))) throw Error('The bridge must use HTTPS.');
  if (url.username || url.password || url.search || url.hash) throw Error('Invalid published bridge address.');
  const health = async () => {
    let response;
    try { response = await fetch(new URL('/health', url), { credentials: 'omit', signal: AbortSignal.timeout(budget()) }); }
    catch { return false; }
    if ([502, 503, 504].includes(response.status)) return false;
    if (!response.ok) throw Error('The published Office port refused the health check (' + response.status + ').');
    let value;
    try { value = await response.json(); } catch { throw Error('The published port did not return an Office health response.'); }
    if (value.service !== 'henia-office' || value.protected !== true || value.version !== 1) throw Error('The published port is not a supported protected Office bridge.');
    return true;
  };
  const recover = !!restart || !(await health());
  const pair = await crypto.subtle.generateKey({ name: 'RSA-OAEP', modulusLength: 2048, publicExponent: new Uint8Array([1, 0, 1]), hash: 'SHA-256' }, false, ['encrypt', 'decrypt']);
  const publicKey = btoa(String.fromCharCode(...new Uint8Array(await crypto.subtle.exportKey('spki', pair.publicKey))));
  const name = 'henia-connect-' + crypto.randomUUID().replaceAll('-', '');
  const marker = 'HENIA_CONNECT_' + crypto.randomUUID().replaceAll('-', '');
  const utility = /^henia-(?:office-service|connect|update)-[a-f0-9]{32}$/;
  let ownedId, ws, before = [], maintenance, serviceMayRun = false, failure;
  try {
    before = await api('GET', '/api/projects');
    if (!Array.isArray(before) || before.some(project => project.name === name)) throw Error('The platform did not provide an isolated connection project.');
    const project = await api('POST', '/api/projects', { name, repo: null });
    if (project.name !== name || !project.id || before.some(row => String(row.id) === String(project.id))) throw Error('The platform did not create an isolated connection terminal.');
    ownedId = project.id;
    const listed = await api('GET', '/api/projects');
    if (!Array.isArray(listed) || !listed.some(row => String(row.id) === String(ownedId) && row.name === name)) throw Error('The platform could not confirm the connection terminal owner.');
    const bootstrap = __SERVICE_BOOTSTRAP__;
    const terminalDeadline = performance.now() + budget(restart ? 80000 : updateReady ? 35000 : 14000);
    const commandFor = () => {
      const startupTimeout = updateReady ? Math.floor(Math.min(restart ? 75000 : 30000, terminalDeadline - performance.now() - 2000)) : 11000;
      if (updateReady && startupTimeout < 1000) throw Error('The Office connection attempt timed out before service recovery.');
      const ownership = `const cp=require('node:child_process');const pane=process.env.TMUX_PANE;if(!/^%[0-9]+$/.test(pane||''))throw Object.assign(Error(),{code:'TERMINAL_OWNER'});const identity=cp.execFileSync('tmux',['display-message','-p','-t',pane,'#{session_name}\\t#{pane_id}'],{encoding:'utf8',timeout:2000,maxBuffer:4096}).trim().split('\\t');if(identity[0]!==${JSON.stringify(name)}||identity[1]!==pane)throw Object.assign(Error(),{code:'TERMINAL_OWNER'});`;
      const startup = recover ? `${ownership}const reply=cp.spawnSync('/usr/bin/python3',['-c',${JSON.stringify(bootstrap)},${JSON.stringify(location.origin)}],{encoding:'utf8',timeout:${startupTimeout},maxBuffer:65536,stdio:['ignore','pipe','pipe']});let state;try{state=JSON.parse(reply.stdout);}catch{throw Object.assign(Error(),{code:'START_FAILED'});}if(!state||typeof state!=='object')throw Object.assign(Error(),{code:'START_FAILED'});if(!['running','started'].includes(state.state))throw Object.assign(Error(),{code:typeof state.error==='string'?state.error.toUpperCase():state.state==='starting'?'STARTING':'START_FAILED'});applied=typeof state.update_version==='string'&&/^[0-9]+\\.[0-9]+\\.[0-9]+$/.test(state.update_version)?state.update_version:null;refused=typeof state.update_error==='string'&&/^[a-z_]{1,64}$/.test(state.update_error)?state.update_error.toUpperCase():null;` : ownership;
      const inspect = `let maintenance;try{const r=require('node:child_process').spawnSync('/usr/bin/python3',['-c',${JSON.stringify(__CONNECTION_PROJECTS__)},${JSON.stringify(JSON.stringify(before.filter(p=>utility.test(p.name)).slice(0,32).map(p=>p.name)))},${JSON.stringify(name)}],{encoding:'utf8',timeout:4000,maxBuffer:8192});if(r.status===0)maintenance=JSON.parse(r.stdout);}catch{};`;
      const program = `const fs=require('node:fs'),os=require('node:os'),path=require('node:path'),crypto=require('node:crypto');let recovering=${recover},applied=null,refused=null;try{${startup}recovering=false;const token=fs.readFileSync(path.join(os.homedir(),'.cache','henia-office','connection-key'),'utf8').trim();if(!/^[A-Za-z0-9_-]{40,128}$/.test(token))throw Error();${inspect}const encrypted=crypto.publicEncrypt({key:Buffer.from(${JSON.stringify(publicKey)},'base64'),format:'der',type:'spki',padding:crypto.constants.RSA_PKCS1_OAEP_PADDING,oaepHash:'sha256'},Buffer.from(token));console.log(${JSON.stringify(marker)}+encrypted.toString('base64')+(applied?':UPDATED:'+applied:'')+(refused?':REFUSED:'+refused:'')+(maintenance?':MAINT:'+Buffer.from(JSON.stringify(maintenance)).toString('base64'):'')+':END');}catch(error){const code=recovering?(/^[A-Z_]{1,64}$/.test(error.code||'')?error.code:'START_FAILED'):'KEY_UNAVAILABLE';console.log(${JSON.stringify(marker)}+':FAILED:'+code+(!recovering&&${recover}?':HOST':''));process.exitCode=1;}`;
      if (new TextEncoder().encode(program).length > 120000) throw Error('The Office bootstrap exceeds the supported terminal command size.');
      return ' node -e \'' + program.replaceAll("'", "'\\''") + '\'\r';
    };
    ws = new WebSocket((location.protocol === 'https:' ? 'wss://' : 'ws://') + location.host + '/ws/term/' + encodeURIComponent(name) + '?cols=160&rows=24');
    ws.binaryType = 'arraybuffer';
    const encrypted = await new Promise((resolve, reject) => {
      let output = '', sent = false;
      const timer = setTimeout(() => reject(Error('The isolated connection terminal timed out.')), Math.max(1, Math.floor(terminalDeadline - performance.now())));
      const fail = message => { clearTimeout(timer); reject(Error(message)); };
      ws.onerror = () => fail('The isolated connection terminal did not open.');
      ws.onclose = () => fail('The isolated connection terminal closed.');
      ws.onmessage = event => {
        output = (output + (typeof event.data === 'string' ? event.data : new TextDecoder().decode(event.data))).slice(-32768);
        if (!sent) { sent = true; try { ws.send(new TextEncoder().encode(commandFor())); } catch (error) { return fail(error.message); } }
        const plain = output.replace(/\x1b\[[0-?]*[ -/]*[@-~]/g, '').replace(/\s/g, '');
        const match = plain.match(new RegExp(marker + '([A-Za-z0-9+/=]+)(?::UPDATED:([0-9]+\\.[0-9]+\\.[0-9]+))?(?::REFUSED:([A-Z_]{1,64}))?(?::MAINT:([A-Za-z0-9+/=]+))?:END'));
        if (match) { clearTimeout(timer); resolve({ cipher: match[1], updated: match[2], refused: match[3], maintenance: match[4] }); }
        else {
          const failed = plain.match(new RegExp(marker + ':FAILED:([A-Z_]{1,64})(:HOST)?'));
          if (failed) { serviceMayRun = !!failed[2]; fail(failed[1] === 'KEY_UNAVAILABLE' ? 'The installed bridge key could not be read.' : 'Office service recovery did not finish (' + failed[1] + '). Check the installed service configuration, then retry.'); }
        }
      };
    });
    serviceMayRun = recover;
    const token = new TextDecoder().decode(await crypto.subtle.decrypt({ name: 'RSA-OAEP' }, pair.privateKey, Uint8Array.from(atob(encrypted.cipher), c => c.charCodeAt(0))));
    if (encrypted.maintenance) { try { maintenance = JSON.parse(atob(encrypted.maintenance)); } catch { /* Keep every utility if inspection was unavailable. */ } }
    // The platform may need a moment to see the port again.
    const reachable = async () => { for (let i = 0; i < (restart ? 8 : 1); i++) { if (i) await new Promise(r => setTimeout(r, 1000)); if (await health()) return true; } return false; };
    if (recover && !(await reachable())) throw Error('The Office service was checked inside the container, but its published port is still unavailable. Check the platform port and retry.');
    return { url: url.href, token, update_version: encrypted.updated, update_error: encrypted.refused };
  } catch (error) { failure = error; throw error; }
  finally {
    ws?.close();
    // Cleanup problems must not hide why the connection itself failed.
    try {
    if (ownedId !== undefined && !(maintenance?.verified === true && maintenance.current === name) && !(serviceMayRun && maintenance?.verified !== true)) {
      const current = await api('GET', '/api/projects', null, true);
      if (!Array.isArray(current)) throw Error('The temporary connection project could not be checked for cleanup.');
      const own = current.find(row => String(row.id) === String(ownedId));
      if (own && own.name !== name) throw Error('The connection project owner changed; it was preserved.');
      if (own) await api('DELETE', '/api/projects/' + encodeURIComponent(ownedId) + '?files=1', null, true);
    }
    } catch (error) { if (!failure) throw error; }
    if (maintenance?.verified === true && utility.test(maintenance.current) && Array.isArray(maintenance.retired)) {
      try {
        const current = await api('GET', '/api/projects', null, true);
        if (Array.isArray(current)) for (const retired of maintenance.retired) {
          if (absoluteDeadline - performance.now() < 4000) break;
          if (typeof retired !== 'string' || !utility.test(retired) || retired === name || retired === maintenance.current) continue;
          const original = before.find(p => p.name === retired);
          const found = current.find(p => p.name === retired && String(p.id) === String(original?.id));
          if (found && original) await api('DELETE', '/api/projects/' + encodeURIComponent(found.id) + '?files=1', null, true);
        }
      } catch { /* Retired utilities can be checked on the next connection. */ }
    }
  }
})().catch(error => ({ error: String(error.message || 'Automatic connection failed.').slice(0, 500) }))

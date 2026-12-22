// Отдельный stage-only job. Не использует FIFO подключения и не запускает службу.
(async () => {
  if (location.origin !== __WORKSPACE_ORIGIN__) throw Error('update_origin');
  const action = __UPDATE_ACTION__;
  if (!/^[a-f0-9]{32}$/.test(action.id)) throw Error('update_identity');
  const name = 'henia-update-' + action.id;
  const jobs = window.__heniaUpdateJobs ??= new Map();
  const page = window.__heniaUpdatePageId ??= crypto.randomUUID().replaceAll('-', '');
  if (action.kind === 'probe') return { page };
  const stages = new Set(['projects_before', 'project_create', 'project_verify', 'terminal_open', 'terminal_wait', 'terminal_send',
    'terminal_result', 'cleanup', 'tmux', 'python_spawn', 'python_exit', 'json_parse', 'result',
    'cfg', 'pending', 'download_open', 'download_read', 'download_write', 'download_hash', 'stage', 'publish']);
  const codes = new Set(['ok', 'running', 'other', 'api_http', 'api_network', 'api_json', 'timeout', 'cancelled', 'identity',
    'terminal', 'result_invalid', 'cleanup_failed', 'tmux_failed', 'python_failed', 'python_timeout', 'json_invalid', 'program_size',
    'http_error', 'url_timeout', 'url_os_error', 'url_error', 'os_error', 'tls_certificate', 'tls_error', 'dns_error',
    'invalid_update_job', 'invalid_update_origin', 'candidate_rejected', 'config_missing',
    'download_cache_full', 'pending_downgrade', 'pending_manifest_changed', 'pending_stage_changed',
    'pending_stage_missing', 'download_identity_changed', 'download_owner_unavailable', 'download_status',
    'download_timeout', 'download_size', 'download_write', 'download_digest', 'download_redirect',
    'stage_capacity', 'stage_failed', 'incompatible_old_core', 'incompatible_schema_policy', 'invalid_archive',
    'asset_mismatch', 'member_mismatch', 'unsafe_private_file', 'unsafe_owner', 'invalid_python',
    'invalid_directory', 'lock_busy', 'invalid_path', 'symlink_path', 'invalid_file', 'file_changed',
    'invalid_config', 'origin_mismatch', 'port_mismatch', 'invalid_bind', 'path_outside_root',
    'installed_path_mismatch', 'token_outside_base', 'invalid_hash', 'hash_mismatch', 'unsafe_update_file',
    'update_file_changed', 'update_write_failed', 'invalid_trusted_descriptor', 'invalid_stage',
    'unsafe_stage', 'update_lock_changed', 'invalid_pending_update', 'update_cleanup_required', 'invalid_update_metadata']);
  const finiteDiagnostic = value => {
    if (!value || !stages.has(value.stage) || !codes.has(value.code)) return undefined;
    const result = { stage: value.stage, code: value.code };
    for (const name of ['http_status', 'os_error', 'exit_code', 'process_id', 'elapsed_ms']) {
      if (Number.isInteger(value[name]) && value[name] >= 0 && value[name] <= 4294967295) result[name] = value[name];
    }
    return result;
  };
  const failures = new WeakMap();
  const mark = (job, stage) => { job.stage = stage; job.diagnostic = { stage, code: 'running' }; };
  const failure = (job, error, code, details = {}) => {
    if (job) {
      const value = finiteDiagnostic({ stage: job.stage, code, ...details });
      if (error && typeof error === 'object') failures.set(error, value);
      job.diagnostic = value;
    }
  };
  const tagged = (job, text, code) => {
    const error = Error(text);
    failure(job, error, code);
    return error;
  };
  const api = async (method, path, body, deadline, job) => {
    const timeout = deadline === undefined ? 2000 : Math.max(1, Math.min(2000, Math.floor(deadline - performance.now())));
    let response;
    try {
      response = await fetch(path, { method, credentials: 'same-origin', signal: AbortSignal.timeout(timeout),
        headers: { 'X-WP': '1', 'Content-Type': 'application/json' }, ...(body && { body: JSON.stringify(body) }) });
    } catch (error) {
      failure(job, error, error?.name === 'TimeoutError' || error?.name === 'AbortError' ? 'timeout' : 'api_network');
      throw error;
    }
    if (job) job.diagnostic = finiteDiagnostic({ stage: job.stage, code: 'ok', http_status: response.status });
    if (!response.ok) {
      const error = Error('update_platform');
      failure(job, error, 'api_http', { http_status: response.status });
      throw error;
    }
    return response.status === 204 ? null : response.json().catch(error => {
      failure(job, error, 'api_json', { http_status: response.status });
      throw error;
    });
  };
  const cleanup = async job => {
    mark(job, 'cleanup');
    job.ws?.close();
    if (job.project === undefined) { if (job.creationPending) throw Error('update_cleanup'); job.cleaned = true; return; }
    const rows = await api('GET', '/api/projects', null, job.deadline, job);
    if (!Array.isArray(rows)) throw Error('update_cleanup');
    const own = rows.find(row => String(row.id) === String(job.project));
    if (own && own.name !== name) throw tagged(job, 'update_identity', 'identity');
    if (own) await api('DELETE', '/api/projects/' + encodeURIComponent(job.project) + '?files=1', null, job.deadline, job);
    job.cleaned = true;
  };
  if (action.kind === 'recover') {
    if (jobs.get(action.id)?.done === false) return { done: false, cleaned: false, cleanup_required: true };
    let project = action.project;
    // Страница перезагрузилась до того, как Henia узнала id: временный проект ищем по его уникальному имени.
    if (project === null) {
      const rows = await api('GET', '/api/projects');
      if (!Array.isArray(rows)) throw Error('update_cleanup');
      const own = rows.filter(row => row.name === name);
      if (own.length > 1) throw Error('update_identity');
      if (own.length) project = String(own[0].id);
    }
    if (project !== null) {
      if (typeof project !== 'string' || !/^\d+$/.test(project)) return { done: true, state: 'error', cleanup_required: true };
      await cleanup({ project });
    }
    jobs.delete(action.id);
    return { done: true, cleaned: true };
  }
  if (action.kind === 'cancel') {
    const job = jobs.get(action.id);
    if (!job) return { done: true, cleaned: action.page === page, cleanup_required: action.page !== page };
    job.cancelled = true;
    job.reject?.(tagged(job, 'update_cancelled', 'cancelled'));
    let timer;
    try { await Promise.race([job.finished, new Promise(resolve => { timer = setTimeout(resolve, 8000); })]); }
    finally { clearTimeout(timer); }
    return { done: job.done === true, cleaned: job.cleaned === true, project: job.project === undefined ? null : String(job.project), cleanup_required: job.cleaned !== true };
  }
  if (action.kind === 'poll') {
    const job = jobs.get(action.id);
    if (!job) return { done: true, state: 'error', cleanup_required: true };
    return { done: job.done === true, state: job.result?.state ?? 'checking', stage_id: job.result?.stage_id,
      error: typeof job.result?.error === 'string' && /^[a-z_]{1,64}$/.test(job.result.error) ? job.result.error : undefined,
      diagnostic: finiteDiagnostic(job.result?.state === 'error' && job.result.diagnostic
        ? job.result.diagnostic : job.failureDiagnostic ?? job.result?.diagnostic ?? job.diagnostic),
      cleaned: job.cleaned === true, project: job.project === undefined ? null : String(job.project), cleanup_required: job.cleanupRequired === true };
  }
  if (action.kind !== 'start' || typeof action.program !== 'string' || new TextEncoder().encode(action.program).length > 98304) throw Error('update_program');
  if (action.page !== page) throw Error('update_page_changed');
  if (jobs.has(action.id)) return { started: true };
  for (const [id, job] of jobs) if (job.done && job.cleaned) jobs.delete(id);
  if (jobs.size >= 2) throw Error('update_busy');
  const job = { project: undefined, done: false, cancelled: false, cleaned: false, ws: null, reject: null, result: null, deadline: performance.now() + 120000 };
  mark(job, 'projects_before');
  jobs.set(action.id, job);
  const checkpoint = () => { if (job.cancelled || performance.now() >= job.deadline - 4000) throw tagged(job, 'update_cancelled', 'cancelled'); };
  const ownApi = (method, path, body) => api(method, path, body, job.deadline - 4000, job);
  job.finished = (async () => {
    try {
      const before = await ownApi('GET', '/api/projects'); checkpoint();
      if (!Array.isArray(before) || before.some(row => row.name === name)) throw tagged(job, 'update_identity', 'identity');
      job.creationPending = true;
      mark(job, 'project_create');
      const created = await ownApi('POST', '/api/projects', { name, repo: null });
      if (created.name !== name || !created.id || before.some(row => String(row.id) === String(created.id))) throw tagged(job, 'update_identity', 'identity');
      job.project = created.id; checkpoint();
      mark(job, 'project_verify');
      const rows = await ownApi('GET', '/api/projects'); checkpoint();
      if (!Array.isArray(rows) || !rows.some(row => String(row.id) === String(job.project) && row.name === name)) throw tagged(job, 'update_identity', 'identity');
      const marker = 'HENIA_STAGE_' + action.id;
      const commandFor = () => {
        checkpoint();
        const timeout = Math.floor(Math.min(110000, job.deadline - performance.now() - 4000));
        if (timeout < 3000) throw tagged(job, 'update_timeout', 'timeout');
        const seconds = Math.floor((timeout - 1000) / 1000);
        const program = `const cp=require('node:child_process');let stage='tmux',code='tmux_failed',exitCode,processId=process.pid;try{const pane=process.env.TMUX_PANE;if(!/^%[0-9]+$/.test(pane||''))throw Error();const owner=cp.execFileSync('tmux',['display-message','-p','-t',pane,'#{session_name}\\t#{pane_id}'],{encoding:'utf8',timeout:2000,maxBuffer:4096}).trim().split('\\t');if(owner[0]!==${JSON.stringify(name)}||owner[1]!==pane)throw Error();stage='python_spawn';code='python_failed';const reply=cp.spawnSync('/usr/bin/python3',['-B','-c',${JSON.stringify(action.program)},${JSON.stringify(String(seconds))}],{encoding:'utf8',timeout:${timeout},maxBuffer:32768,stdio:['ignore','pipe','pipe']});stage='python_exit';processId=Number.isInteger(reply.pid)&&reply.pid>0?reply.pid:undefined;if(Number.isInteger(reply.status)&&reply.status>=0&&reply.status<=4294967295)exitCode=reply.status;if(reply.error?.code==='ETIMEDOUT')code='python_timeout';if(reply.status!==0||reply.error)throw Error();stage='json_parse';code='json_invalid';const result=JSON.parse(reply.stdout);stage='result';code='result_invalid';if(!result||!['staged','current','error'].includes(result.state))throw Error();result.diagnostic??={stage,code:'ok',...(processId!==undefined&&{process_id:processId}),...(exitCode!==undefined&&{exit_code:exitCode})};console.log(${JSON.stringify(marker)}+Buffer.from(JSON.stringify(result)).toString('base64')+':END');}catch{const result={state:'error',diagnostic:{stage,code,...(processId!==undefined&&{process_id:processId}),...(exitCode!==undefined&&{exit_code:exitCode})}};console.log(${JSON.stringify(marker)}+Buffer.from(JSON.stringify(result)).toString('base64')+':END');process.exitCode=1;}`;
        if (new TextEncoder().encode(program).length > 120000) throw tagged(job, 'update_program', 'program_size');
        return " node -e '" + program.replaceAll("'", "'\\''") + "'\r";
      };
      mark(job, 'terminal_open');
      const ws = job.ws = new WebSocket((location.protocol === 'https:' ? 'wss://' : 'ws://') + location.host + '/ws/term/' + encodeURIComponent(name) + '?cols=160&rows=24');
      ws.binaryType = 'arraybuffer';
      job.result = await new Promise((resolve, reject) => {
        mark(job, 'terminal_wait');
        let output = '', sent = false;
        const timer = setTimeout(() => reject(tagged(job, 'update_timeout', 'timeout')), Math.max(1, Math.floor(job.deadline - performance.now() - 4000)));
        const finish = (error, value) => { clearTimeout(timer); error ? reject(error) : resolve(value); };
        job.reject = error => finish(error);
        ws.onerror = () => finish(tagged(job, 'update_terminal', 'terminal'));
        ws.onclose = () => finish(tagged(job, 'update_terminal', 'terminal'));
        ws.onmessage = event => {
          if (job.cancelled) return finish(tagged(job, 'update_cancelled', 'cancelled'));
          output = (output + (typeof event.data === 'string' ? event.data : new TextDecoder().decode(event.data))).slice(-65536);
          if (!sent) {
            sent = true; mark(job, 'terminal_send');
            try { ws.send(new TextEncoder().encode(commandFor())); }
            catch (cause) {
              const original = failures.get(cause) ?? finiteDiagnostic({ stage: job.stage, code: 'other' });
              const error = tagged(job, 'update_timeout', 'timeout');
              failures.set(error, original);
              return finish(error);
            }
          }
          const clean = output.replace(/\x1b\[[0-?]*[ -/]*[@-~]/g, '').replace(/\s/g, '');
          const match = clean.match(new RegExp(marker + '([A-Za-z0-9+/=]{1,16384}):END'));
          if (match) { mark(job, 'terminal_result'); try { finish(null, JSON.parse(atob(match[1]))); } catch { finish(tagged(job, 'update_result', 'result_invalid')); } }
        };
      });
    } catch (error) {
      job.failureDiagnostic = failures.get(error) ?? finiteDiagnostic({ stage: job.stage, code: 'other' });
      job.result = { state: 'error' };
    }
    finally {
      try { await cleanup(job); } catch (error) {
        job.cleanupRequired = true;
        job.failureDiagnostic ??= failures.get(error) ?? finiteDiagnostic({ stage: 'cleanup', code: 'cleanup_failed' });
      }
      job.done = true;
    }
  })();
  return { started: true };
})()

async (page) => {
  const config = new URL(page.url());
  const local = config.origin;
  const remote = config.searchParams.get('remote');
  if (!remote) throw Error('Откройте fixture с параметром remote=<remote fixture origin>');
  const results = [];
  const assert = (value, message) => { if (!value) throw Error(message); };
  for (const width of [1280, 390]) {
    await page.setViewportSize({ width, height: 850 });
    for (const engine of ['api', 'claude-code', 'codex']) {
      for (const surface of ['local', 'office', 'phone', 'phone-office']) {
        const origin = surface.startsWith('phone') ? remote : local;
        const office = surface.endsWith('office');
        const phone = surface.startsWith('phone');
        const url = origin + '/src/e2e/' + (office ? 'slash-host.html' : 'slash.html') + '?engine=' + engine;
        await page.goto(url);
        const scope = office ? page.frameLocator('iframe') : page;
        const area = scope.locator('textarea').first();
        await area.waitFor();
        await area.fill('');
        await area.press('/');
        await scope.getByRole('listbox').waitFor();
        const words = await scope.locator('.slash-w').allTextContents();
        assert(words.includes('/new') && words.includes('/theme'), surface + ': команды отсутствуют');
        assert(!words.includes('/disabled') && words.includes('/pdf') === !phone && words.includes('/new-2') === !phone, 'Фильтр skills/collision и phone allowlist');
        assert(words.includes('/model') === (engine === 'api'), 'API/CLI фильтр /model');
        assert(words.includes('/compact') === (engine === 'api'), 'API/CLI фильтр /compact');
        const bounds = await scope.getByRole('listbox').boundingBox();
        assert(bounds && bounds.y >= 0 && bounds.y + bounds.height <= 850, 'Меню за пределами viewport');
        await area.press('ArrowDown');
        const selected = await scope.getByRole('option', { selected: true }).locator('.slash-w').textContent();
        await area.press('Tab');
        assert(await area.inputValue() === selected + ' ', 'Tab не завершил выбранную команду');
        assert(await area.evaluate(el => el === document.activeElement), 'Потерян focus');
        await area.fill('/theme');
        const ime = await area.evaluate(el => {
          const events = [
            new KeyboardEvent('keydown', { key: 'Enter', isComposing: true, bubbles: true, cancelable: true }),
            new KeyboardEvent('keydown', { key: 'Enter', keyCode: 229, bubbles: true, cancelable: true }),
            new KeyboardEvent('keydown', { key: 'ArrowDown', isComposing: true, bubbles: true, cancelable: true }),
            new KeyboardEvent('keydown', { key: 'Escape', isComposing: true, bubbles: true, cancelable: true }),
          ];
          return events.map(e => { el.dispatchEvent(e); return e.defaultPrevented; });
        });
        assert(ime.every(x => !x), 'IME перехвачен');
        assert(await area.inputValue() === '/theme', 'IME выполнил команду');
        await area.press('Enter');
        await scope.getByRole('listbox').waitFor({ state: 'detached' });
        assert(await area.inputValue() === '', 'Enter не выполнил команду');
        await area.press('/');
        await scope.getByRole('listbox').waitFor();
        await area.press('Escape');
        assert(await scope.getByRole('listbox').count() === 0, 'Escape не закрыл меню');
        await area.press('Backspace');
        await area.press('/');
        await scope.getByRole('listbox').waitFor({ timeout: 1500 });
        await scope.getByRole('option').filter({ has: scope.locator('.slash-w', { hasText: phone ? /^\/search$/ : /^\/pdf$/ }) }).click();
        assert(await area.inputValue() === (phone ? '/search ' : '/pdf '), 'Pointer selection');
        assert(await area.evaluate(el => el === document.activeElement), 'Pointer потерял focus');
        await area.press('Escape');
        if (!phone) { await area.fill('/pdf task'); await area.press('Enter'); }
        await area.fill('/unknown-fixture-command');
        await area.press('Enter');
        const data = await area.evaluate(el => {
          const api = el.ownerDocument.defaultView.slashFixture;
          return { sends: api.sends, errors: api.errors, remote: api.remoteClient };
        });
        assert(data.sends.some(x => x.includes('"id":"pdf"') && x.includes('task')) === !phone, 'Skill identity/send');
        assert(data.sends.includes('/unknown-fixture-command'), 'Неизвестная команда потеряна');
        assert(data.errors.length === 0, 'Fixture errors: ' + data.errors);
        assert(data.remote === surface.startsWith('phone'), 'Неверный build mode');
        results.push({ width, engine, surface, commands: words });
      }
    }
  }
  for (const suffix of ['&empty=1', '&delay=1']) {
    await page.goto(local + '/src/e2e/slash.html?engine=codex' + suffix);
    const area = page.locator('textarea').first();
    await area.fill(''); await area.press('/');
    await page.getByRole('listbox').waitFor();
    assert(await page.locator('.slash-w', { hasText: /^\/theme$/ }).count() === 1, 'Пустой/медленный источник скрывает builtins');
    assert(await page.locator('.slash-w', { hasText: /^\/pdf$/ }).count() === 0, 'Выдуманный skill');
    if (suffix.includes('delay')) {
      await page.evaluate(() => window.slashFixture.releaseSkills());
      await page.locator('.slash-w', { hasText: /^\/pdf$/ }).waitFor();
    }
  }
  await page.goto(local + '/src/e2e/slash.html?engine=codex&delay=1');
  const area = page.locator('textarea').first();
  await area.fill(''); await area.press('/');
  await page.getByRole('listbox').waitFor();
  await page.evaluate(() => { window.slashFixture.skills = []; window.slashFixture.reload(); });
  await page.evaluate(() => window.slashFixture.releaseSkills(1));
  await page.evaluate(() => window.slashFixture.releaseSkills(0));
  await page.waitForTimeout(100);
  assert(await page.locator('.slash-w', { hasText: /^\/pdf$/ }).count() === 0, 'Устаревшая загрузка заменила свежую');
  await area.fill('plain');
  const imeEmpty = await area.evaluate(el => {
    const e = new KeyboardEvent('keydown', { key: 'Enter', keyCode: 229, bubbles: true, cancelable: true });
    el.dispatchEvent(e); return e.defaultPrevented;
  });
  assert(!imeEmpty && await area.inputValue() === 'plain', 'IME отправил обычный текст');
  return { passed: results.length, matrix: results, emptyAndDelayed: true, staleReload: true, imeWithoutMenu: true };
}

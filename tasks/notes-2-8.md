# Разведка п.2-8 — дистиллят (читать после компакшна)

## п.5 fast-fail (runtime-inject.js rpcInvoke:287-315)
Сейчас: демон мёртв → rpcSend false → invoke в queue → 30с таймаут. Очередь нужна для
транзиентных разрывов. Дизайн фикса: если ws НИКОГДА не подключался за эту сессию
(st.hello===null и ни одного successful open) — быстрый reject (2-3с или сразу).
Если подключался и упал — оставить очередь (транзиент). Точка правки: rpcInvoke + getRpcState.

## п.8 malformed-защита — КОРЕНЬ НАЙДЕН
dynNormalizeList (1502-1519) ПРОПУСКАЕТ битые записи → их id нет в seen{} → цикл 1579-1589
трактует плагин как УДАЛЁННЫЙ и unregister'ит живую вкладку! Фикс: различать «отсутствует
в списке» vs «запись битая» — битые id помечать seen, не unregister. Либо демон не должен
отдавать битые записи (list_dynamic читает entry file — при ошибке чтения запись просто
не попадает: workshop.rs:142-143 read_to_string match — посмотреть что в Err ветке!)

## п.6 dispose-хук
Hot re-eval (dynSync:1550-1571) eval'ит новый код поверх, но side-эффекты старой инкарнации
(ws-подписки, интервалы) живы. Фикс: перед re-eval вызывать dispose() старых def'ов
(plugin API расширить опциональным dispose/unmount). dynLoader.types[id] хранит старые def.

## п.7 async-register зомби — разведка не проведена
Гипотеза: плагин регистрирует типы асинхронно (setTimeout) — snapshot/diff не ловит.

## п.3 workshop.logs — нужно: демон хранит backend stderr? Проверить backend.rs supervise.
## п.4 кэш витрины — найти GitHub search в workshop UI секции runtime (WS_I18N ~1656+).

## ПОРЯДОК: все правки одним заходом → один перепатч клиента в конце.

## ДОБЫТО (вторая волна)
- п.8: демон list_dynamic молча скипает плагин при ошибке чтения entry (workshop.rs:147-153)
  → id пропадает из списка → runtime unregister ЖИВОЙ вкладки. Фикс-дизайн: демон отдаёт
  tombstone {id, error:true} вместо пропуска → runtime помечает seen но не eval'ит и не unregister.
- п.3: backend stderr сейчас просто форвардится в daemon stderr (backend.rs:58 spawn_stderr_forwarder)
  — НИГДЕ не сохраняется. workshop.logs требует: писать stderr в per-backend лог-файл
  (напр. <plugin>/backend.log с ротацией) + RPC чтения хвоста.
- п.4: GitHub search в runtime-inject.js:2053 (fetch api.github.com/search/repositories?q=topic:devin-tab)
  — кэшировать ответ (TTL ~5мин, invalidate по кнопке refresh).

## ПРОГРЕСС РЕАЛИЗАЦИИ (обновлять!)
- [x] п.5 fast-fail СДЕЛАНО: everConnected флаг в rpcState (init false, set в onopen),
  rpcInvoke таймаут 3с если никогда не подключался / 30с если был коннект. runtime-inject.js НЕ закоммичено.
- [x] п.8 СДЕЛАНО: daemon tombstone {id,error:true} при нечитаемом entry (workshop.rs list_dynamic) + runtime: normalize несёт error, dynSync skip-eval но seen (не unregister). НЕ закоммичено
- [x] п.6 dispose-хук СДЕЛАНО: dynDisposeDef хелпер; vanish-пath dispose в dynUnregister; hot re-eval — dispose всех prevTypes ПОСЛЕ успешного eval (dedupe по объекту)
- [x] п.4 СДЕЛАНО: module-level ghSearchCache TTL 300с, store при успехе, lookup в loadDiscover
- [ ] п.7 async-register зомби — гипотеза: diff после eval не ловит setTimeout-регистрации, фикс — отложенный повторный diff ~250мс и merge в types
- [ ] п.3 workshop.logs — stderr в per-backend лог-файл + RPC + кнопка
НЕ ЗАБЫТЬ: один перепатч клиента в конце всех JS-правок, потом user restart.

## п.4 УТОЧНЕНИЕ: loadDiscover уже не перезапрашивает внутри одного mount (state.gh.items && !force → return)
Корень: state живёт per-mount → при переоткрытии вкладки мастерской state с нуля → refetch.
Фикс: module-level кэш вне state: var ghCache={at:0,items:null}; TTL 300с; loadDiscover сначала
смотрит туда. Точка: runtime-inject.js loadDiscover ~2072-2120. state.gh инициализация — найти
где state создаётся (wsCreateState?).

## п.7 В ПРОЦЕССЕ — что сделано/осталось:
- [x] dynRecentEval {id,until} объявлен рядом с dynLoader (~line 1409)
- [ ] осталось 2 правки: (1) в dynEvalPlugin (~line 1457-1461, после `var ok = true;` ПЕРЕД try) вставить
  dynRecentEval.id=id; dynRecentEval.until=Date.now()+250; — точный анкор: строки
  "var before = dynSnapshot();" + "var ok = true;" + "try {" идут подряд, eval внутри try с комментариями
  (2) в registerTab (~line 2402+): после registry[type]=def вставить merge:
  if (dynRecentEval.id && Date.now() < dynRecentEval.until) { var lt=dynLoader.types[dynRecentEval.id]; if (lt && !lt[type]) lt[type]=def; }
  ВНИМАНИЕ: dynLoader/dynRecentEval объявлены ПОЗЖЕ registerTab в файле? проверить порядок — registerTab
  на ~2440, dynLoader на ~1409 — порядок ок, dynRecentEval доступен (оба в одном IIFE scope, var hoisting)

## СТАТУС НА КОМПАКШН: п.5, п.8, п.6, п.4, п.7 — ВСЕ ПРАВКИ JS+Rust ВНЕСЕНЫ (не закоммичено!)
Осталось: п.3 workshop.logs (backend.rs stderr tee в <plugin>/backend.log + workshop.logs RPC
чтение хвоста + кнопка в workshop UI runtime). Затем: cargo test+build, коммит, редеплой демона
(подмена exe как в прошлый раз), перепатч клиента apply, user restart, п.2 e2e валидация.

## п.3 ПРОГРЕСС: backend.rs tee stderr→<plugin>/backend.log с капом 256KiB СДЕЛАНО,
workshop.logs RPC СДЕЛАНО (method filter + dispatch + read_backend_log, 200 строк хвоста).
ОСТАЛОСЬ: UI-кнопка в workshop — найти заглушку в runtime-inject.js (искать "скоро" / logs /
wsT('logs')). Затем cargo test+build --release, коммит, редеплой демона, перепатч, user restart, п.2.

## п.3 ЗАКРЫТ ПОЛНОСТЬЮ: UI-кнопка уже была впрок (doLogs:2034 вызывает workshop.logs,
принимает {lines}). Контракты совпали. ВСЕ ПРАВКИ п.2-8 ВНЕСЕНЫ.
СДЕЛАНО: cargo test 32+32 ok, syntax-ok, коммиты 319e42f+07ff4de запушены. ДЕМОН ЗАДЕПЛОЕН (новый exe, порт 8793 ок). ОСТАЛОСЬ: перепатч клиента →
перепатч клиента → user restart → п.2 e2e.

## ПЕРЕПАТЧ ВЫПОЛНЕН: rule 17 PATCHED, остальные already. ЖДЁМ: user restart клиента,
затем п.2 e2e + smoke-проверки (логи в мастерской, кэш витрины, fast-fail).

## ИНЦИДЕНТ: после рестарта subagents-tab НЕ зарегистрирован. КОРЕНЬ: Trusted Types
eval строки запрещён (EvalError live). CSP-зонд обманул — CDP-консоль не подчиняется TT страницы!
Бонус-находка: раньше вкладка жила через BAKED path (запечённую при патче), но cleanup удалил
plugins/subagents-tab из репо → baked больше нет → вся надежда на dynamic eval, который тихо
умирал всегда. ФИКС: trustedTypes.createPolicy + createScript в dynEvalPlugin.

## TT-ФИКС В ПРОЦЕССЕ: dynWrapScript добавлен в dynEvalPlugin (createPolicy 'devin-tab-dyn'),
syntax-ok, НЕ закоммичено, НЕ перепатчено. НО: живой тест createPolicy('dta-test') → "Policy disallowed"
=> в CSP есть trusted-types directive со списком разрешённых имён! Regex схватил обрывок
require-trusted-types-for, не саму директиву. СЛЕДУЮЩЕЕ: вытащить ПОЛНЫЙ CSP текст, найти
директиву trusted-types и список разрешённых имён политик; использовать разрешённое имя
(или 'default'). Инструмент: cdp_eval2.ps1 -Expr. Альтернатива если ничего не разрешено:
blob-import путь (probe показывал blob import работал).
CDP-скрипты: /c/Users/1/AppData/Local/Temp/cdp_eval2.ps1, cdp_syntax.ps1, cdp_console.ps1

## CSP trusted-types allowlist захвачен (обрезок): devinWebappHost devinRumReplayWorker
devinDesktopShellSplash vscode-bootstrapImportMap amdLoader cellRendererEditorText codeMapViewer
collapsedCellPreview defaultWorkerFactory diffDeletionZone diffEditorWid... (обрезан на 220 chars)
СЛЕДУЮЩЕЕ: (1) проверить есть ли 'default' в списке + не занято ли devinWebappHost —
дубликаты имён бросают; (2) fallback-путь: dynamic import из blob: — зонд показывал работает,
script-src blob: разрешён, TT не требуется; минус — module semantics вместо script
(var не лепится в window, свой scope). Возможно гибрид: blob-import как главный путь.
Проверки делать cdp_eval2.ps1 -Expr в живом клиенте.

## РЕШЕНИЕ ПО TT: ВСЕ createPolicy fail (даже allowlist-имена — дубликаты или строже).
TT-путь мёртвый. ПИВОТ: dynamic import из blob: — TT не применим к import (не string-sink),
script-src blob: разрешён CSP. Семантика модуля: window.DevinTabAPI доступен, var module-local
(даже лучше изоляция). dynEvalPlugin становится async: Blob+createObjectURL+import(url),
.then/.catch, dynSync реструктурировать — per-plugin fire-and-forget с bookkeeping.
dynWrapScript уже в файле но бесполезен — выпилить при реализации.
ПЕРЕПАТЧ И РЕСТАРТ НЕ ДЕЛАЛИ — runtime-inject.js содержит только TT-черновик (dynWrapScript).
НЕ КОММИЧЕНО. Инструменты в /c/Users/1/AppData/Local/Temp/cdp_*.ps1.

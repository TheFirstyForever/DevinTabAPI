# Subagent Viewer — состояние проекта (обновляй по ходу!)

## Цель
Расширение (VS Code extension / VSIX) для Devin Desktop: разговоры субагентов
как чистые отдельные чаты во вкладках правой панели, вместо вычитывания в истории родителя.
Пользователь (не программист) хочет: субагент появился → вкладка с его чатом; удобно читать.

## Актуальный статус DevinTabAPI (02.12.2026)
Адаптация к Devin Desktop 1.141.2 завершена и подтверждена пользователем живьём.
Ключевые изменения: runtime+plugins больше не вшиваются в legacy
`chunk-WorkspaceTabPanel/Root-*`; target находится по content anchor
`sessionTabs.childComputerNotRunning` среди актуальных `chunk-app-initial-*`.
Rule 04 теперь использует defensive fallback `window.__DTA_HOST?...:null`,
поэтому отсутствие runtime не должно ронять весь React UI. Rules 06/09 выключены
как устаревшие после переписывания меню Cognition. Проверки перед применением:
`cargo test` 19+19 passed, `cargo build` OK, `verify` OK; пользователь после
ручного перезапуска подтвердил работоспособность вкладок.

## Доказанные факты (не перепроверять!)
- Хост расширений в Devin Desktop ЖИВ: ~/.windsurf/extensions и ~/.vscode/extensions содержат
  пользовательские расширения (ms-python, debugpy, blinter). VSIX-механизм рабочий.
- База: C:\Users\1\AppData\Roaming\devin\cli\sessions.db (SQLite, WAL).
- Таблица subagent_heads: session_id, agent_id, chain_node_id, updated_at. 70 строк.
  Пример: сессия adhesive-point, agent e1c364de → chain_node_id 507.
- Таблица message_nodes: row_id, session_id, node_id, parent_node_id, chat_message, created_at, metadata.
  chat_message — JSON (смотреть _probe1.json — 21 строка дампа нод 500-520 adhesive-point).
  metadata обычно null, иногда {"summarized_from":null,"num_tokens_preceding":N,...}.
- НЕВЫЯСНЕНО: как отличить ноды субагента от нод родителя; структура chat_message JSON;
  линейная ли цепочка субагента от chain_node_id.
- Правой панели вкладки (Browser/Terminal) — архитектурно editor-area tabs VS Code.
  Webview-панели расширений открываются там же. tabGroups API даёт управление вкладками.
- Плагины UI НЕ умеют вообще — только расширения. Хуки/правила заморожены на старте сессии.

## Окружение
- Windows, shell=bash (Git Bash). python мёртв — использовать `py` (3.14). Кириллица в консоли мозайка — выводить через sys.stdout.reconfigure(encoding='utf-8').
- Проект: C:\Users\1\devin-toolkit\
- Devin CLI bin: C:\Users\1\AppData\Local\Programs\Devin\resources\app\extensions\windsurf\devin\bin\devin.exe
- Доки Devin: C:\Users\1\AppData\Local\Programs\Devin\resources\app\extensions\windsurf\devin\share\devin\docs\

## Статус: MVP УСТАНОВЛЕН (30.11.2026), ждёт боевой проверки пользователем
- Формат раскодирован: chain_node_id в subagent_heads = ГОЛОВА цепи субагента.
  Экстракция: идём назад по parent_node_id до первого role=user включительно (стартовый промпт).
  chat_message = JSON {role, content, tool_calls, tool_call_id}. Проверено: adhesive-point/e1c364de, 85 хопов.
- extractor.py (ext/) — работает: list = 70 агентов с первыми промптами, chain = полный диалог.
- extension.js — webview-панель, shell-out к `py extractor.py`, автообновление 5с.
- VSIX собран вручную zip'ом (build_vsix.py), установлен через
  `devin-desktop.cmd --install-extension` — успех. Лежит в ~/.vscode/extensions/local.subagent-viewer-0.1.0
- Запуск: перезапуск Devin Desktop → Ctrl+Shift+P → «Subagent Viewer: Open».
- НЕПРОВЕРЕНО: жив ли `py` в PATH extension host'а; открывается ли панель; рендер данных.
  Если py не резолвится — вариант: полный путь C:\Users\1\AppData\Local\Python\...\py или node:sqlite.

## Следующие шаги
1. Боевая проверка пользователем → чинить что сломается.
2. Улучшения: привязка к ТЕКУЩЕЙ сессии (а не все 70), индикатор running/finished,
   заголовки агентов осмысленнее, кэш цепочек (85 хопов × 70 агентов = медленный list!).

## НОВОЕ НАПРАВЛЕНИЕ (приоритет): патчер нативной вкладки
Пользователь заказал patch-devin: инъекция НАТИВНОЙ вкладки в Agents view (правая панель
с табами Browser/Terminal/Subagents) напрямую в клиентские файлы Devin Desktop.
Требования: идемпотентный скрипт, бэкапы .bak, флаг --restore, пересчёт SHA-256
в product.json checksums (обход "installation appears corrupt"), показать план ДО правок.
Факты: app РАСПАКОВАН (нет app.asar): out/, extensions/, node_modules/. CLI: bin/devin-desktop.cmd.
Субагент d8de065f копает: где строка "Subagents"/"New tab", типы вкладок, checksums в product.json.
Жду его отчёт → показать пользователю файлы+фрагменты+план → после одобрения писать patcher.
UI-модуль для монтирования: переупаковать webview-чат из ext/extension.js в автономный JS
(данные — через extractor.py, вызываемый... вопрос: из renderer-процесса нет node —
нужен локальный http-сервер-шлюз или читать db через прокинутый мост; РЕШИТЬ после разведки).

## РЕВЕРС ЗАВЕРШЁН (сессия trusted-citizen) — модель жизненного цикла вкладки
Все имена минифицированные, позиции для Devin Desktop версии Nov 25 2025.

### Цепочка: клик в меню → tab-объект → рендер
1. Меню "+": компонент `FL` в chunk-EmbeddedSession-kA4_l85J.js @138891.
   Итерирует `availableFixedTypes` ($e@250982 = фильтр от ES). ES = мастер-массив `Kt`
   из chunk-app-initial-B5_wt4rw.js (export `t`, в on() @конец файла):
   Kt=[diff,worklog,browser,ios_simulator,android_emulator,vscode,agents,segmentation,todo,
       findings,scan_findings,bulk_scan,connection_schedule,board,campaign,migration_plan,artifacts]
   Фильтр $e: НЕИЗВЕСТНЫЙ тип проходит (финальная ветка true) — достаточно добавить в Kt!
2. Predefined: `LL=new Set([worklog,vscode,browser,diff,agents,todo])` @146836 EmbeddedSession.
   ML(e)=LL.has(e). В onSelect меню: `if(ML(e)||RL.has(e)){d({type:e},{source:'add_tab_menu'})}`.
   Тип НЕ в LL/RL и нет в fe-map → клик мёртвый! subagents ОБЯЗАТЕЛЬНО в LL или RL.
3. openTab = `Pt()` в B5_wt4rw (export `w`, в ES импортирован как kS→nt).
   Внутри: `a=Ee(a)` нормализация (НЕ ПРОВЕРЕНО что делает!), потом `Ae(state,tab,placement)`.
4. Tab-объект singleton: `{type:'subagents'}` — плоский, без полей.
5. Ключ вкладки: ДВА сериализатора, оба switch по type БЕЗ default:
   - `Z` в chunk-app-initial-CDrYMU1w.js @65927 (export `jo`). Singleton-типы: return e.type.
   - `St` в B5_wt4rw (export `r`, строка 7 _slice_b5_full.txt) — для URL ?tab= и сравнений.
   ОБА надо патчить: добавить `case\`subagents\`:` в singleton-группу (та что return e.type).
6. Label/icon: реестр `yv` в CDrYMU1w @163373 (объект 36 типов, 4953 chars).
   Lookup `mv(type,t)`, обёртка `_v` (export `dn`, в ES = Pf). Fallback неизвестного:
   {label:type,icon:null} — не ломается, но добавим красивую запись.
7. Рендер: `ER` в chunk-WorkspaceTabPanel-CRA66djp.js @~374800 (export `t`, в SessionPane = yt).
   `function ER({tab:e,devinId:t,state}){let a=(e,t)=>(0,OR.jsx)(Lm,{tabType:e,children:t});
   switch(e.type){...case\`agents\`:return a(\`agents\`,(0,OR.jsx)(nM,{devinId:t}));...default:return null}}`
   Простейший паттерн клонирования — agents/todo. Нет default → обязательно патчить.

### Сериализация/восстановление (Wt state machine в B5_wt4rw, строка 29)
- Сохранение: `q(e,tabs,selectedTabId,closedTabIds,...)` debounced 100ms — куда, не выяснено
  (скорее всего localStorage или сервер, JSON как есть — без валидации типов).
- Восстановление фильтрует ТОЛЬКО shell — неизвестные типы выживают перезапуск.
- closedTabIds — Set ключей (St/Z сериализованных).

### Инструменты проекта
- slicer.py — byte-slice для минифицированных чанков (--dump/--lines/anchor).
- probe.py — regex-зонд (импортируй из python, НЕ через shell — экранирование $ адское).
- _slice_b5_full.txt — полный дамп B5_wt4rw с разбивкой по функциям.
- _slice_wtp_dispatch.txt — полный switch ER.

### ПЛАН ПАТЧА (4 файла, все в assets/, checksums не покрывают)
A. chunk-app-initial-B5_wt4rw.js:
   1. В Kt добавить `,\`subagents\`` (перед закр. скобкой массива).
   2. В St() добавить `case\`subagents\`:` в singleton-группу.
   3. В Qt (sort order) опционально — иначе в конец меню (приемлемо).
B. chunk-app-initial-CDrYMU1w.js:
   4. В Z() добавить `case\`subagents\`:` в singleton-группу.
   5. В yv добавить запись `subagents:{labelKey:???,icon:...,contentClassName:\`mt-2 overflow-y-auto\`}` —
      labelKey требует i18n ключа! ПРОБЛЕМА: ключа sessionTabs.subagents нет. Варианты:
      посмотреть как mv использует labelKey (t.t(labelKey)) — если ключа нет, i18n вернёт
      сам ключ или пустую строку. Альтернатива: НЕ добавлять в yv — fallback label='subagents'.
      РЕШИТЬ: можно захардкодить label патчем в mv или добавить fake-labelKey и проверить.
      Лучше: патчить `_v` не надо — простейший вариант: оставить fallback, но тогда label='subagents'
      lowercase. Компромисс: в mv после `let n=...` ничего не трогаем; вместо этого патчим
      сам fallback: `if(!r)return{label:e,...}` → для subagents вернуть красивое. Или проще:
      i18n-ключи лежат в translation json — можно добавить ключ туда! НАЙТИ файл переводов.
C. chunk-EmbeddedSession-kA4_l85J.js:
   6. В LL Set добавить `,\`subagents\`` → пункт в меню, клик создаёт {type:'subagents'}.
D. chunk-WorkspaceTabPanel-CRA66djp.js:
   7. В ER switch: `case\`subagents\`:return a(\`subagents\`,(0,OR.jsx)(SUBAGENTS_COMP,{devinId:t}))`
      перед default. Якорь: `case\`agents\`:return a(\`agents\`,(0,OR.jsx)(nM,{devinId:t}))`.
   8. Сам компонент SUBAGENTS_COMP — дописать в конец чанка перед export.
      Нативный React: fetch к localhost-шлюзу extractor.py, рендер чата.
      Иконка/стили — className tailwind как у соседей.

### Блокеры проверены — ВСЕ ЧИСТО
- Ee (нормализация в openTab) = `Ou` в CDrYMU1w @69599: тривиальна, только vscode дополняет
  ephemeral:true. Неизвестные типы проходят as-is. НЕ БЛОКЕР.
- Ae (добавление в state) = `Ru` @70772: НЕТ фильтрации по типам. Логика: ключ Z(tab), поиск
  дубликата, insert через Lu с placement. Единственное требование — Z не undefined (патчим!).
- i18n РЕШЕНО: переводы в chunk-entry-host-editor-mode-menu-YBFbD6R1.js (en, 2.6MB) +
  chunk-de/es/ja-*.js. Структура: внутри chunk'а объекты вида sessionTabs:{progress:`...`}.
  Патч: добавить `subagents:\`Subagents\`` в sessionTabs объект en-локали (fallback для всех).
  Якорь: строка `worklogDescription:\`Understand Devin's history and actions\`` рядом.
- PredefinedTab меню: label/icon берутся из Pf→_v→mv→yv — patched yv запись подхватится.

### План патча v2 (итоговый, 5 файлов)
A. B5_wt4rw.js: Kt += `,\`subagents\`` (перед ]); St() += case в singleton-группу.
B. CDrYMU1w.js: Z() += case в singleton-группу; yv += `subagents:{labelKey:\`sessionTabs.subagents\`,
   icon:<клонировать иконку agents (0,$.jsx)(???)>,contentClassName:\`mt-2 overflow-y-auto\`}` —
   вставить ПОСЛЕ записи agents (скопировать её иконку-выражение из дампа yv, оно в _slice файле).
   Найти: запись agents в yv — `agents:{labelKey:\`sessionTabs.agents\`,icon:(0,$.jsx)(ХХ,{})...`.
C. EmbeddedSession.js: LL Set += `,\`subagents\`` — якорь `new Set([\`worklog\`,\`vscode\`,\`browser\`,\`diff\`,\`agents\`,\`todo\`])`.
D. WorkspaceTabPanel.js: ER switch += `case\`subagents\`:return a(\`subagents\`,(0,OR.jsx)(ZZZ,{devinId:t}));`
   перед `case\`agents\`` или после — якорь `case\`agents\`:return a(\`agents\`,(0,OR.jsx)(nM,{devinId:t}))`.
   + в конец файла перед export дописать компонент ZZZ (React, fetch к шлюзу, рендер чата).
   Имя компонента — уникальное неиспользуемое, напр. `SVT` (проверить отсутствие в файле!).
E. chunk-entry-host-editor-mode-menu-YBFbD6R1.js: в sessionTabs en-локали += ключ subagents.
   ВНИМАНИЕ: это большой файл, патч точечный по якорю `agents:\`...\`` внутри sessionTabs.

### Данные — сервер-шлюз
python localhost (порт выбрать свободный фикс, напр. 8765+): GET /list, /chain?agent=X —
обёртка над ext/extractor.py. Автостарт: планировщик Windows или существующий хук-механизм.
Вкладка делает fetch('http://127.0.0.1:PORT/list') — CORS не нужен (same process? нет —
renderer это браузерный контекст, нужен Access-Control-Allow-Origin: * в ответах шлюза).

## ПЛАН ОДОБРЕН + ДОП. ТРЕБОВАНИЯ (30.11) — детали в PLAN.md!
Пользователь одобрил план патча. Новые требования:
1. Данные из клиента/бэкенда (не sqlite) если возможно — точечная синхронизация.
2. Живые/завершённые субагенты — две секции; завершённый переезжает, юзера НЕ выкидывает
   из открытого чата; юзер уходит сам → агент в «Завершённые».
3. План детально задокументирован в PLAN.md (читай его первым!).
КЛЮЧЕВАЯ НАХОДКА: transcript.subagentRuns в renderer-store — Map agentId →
{title, finished} — статусы уже синкаются нативно! НЕ ВЫЯСНЕНО: есть ли там сами
СООБЩЕНИЯ чатов. Следующий шаг разведки: определение subagentRuns, компонент nM
(agents-вкладка в WorkspaceTabPanel) — как она рендерит субагентов и откуда данные.
ПОРЯДОК РАБОТ: 1) разведка subagentRuns/messages → 2) patch-devin.py + компонент SVT →
3) python-шлюз (если сообщений в сторе нет) → 4) тест-цикл.

## ФОРМАТЫ ДАННЫХ extractor.py (точные, из кода)
- list → {"agents":[{session_id, session_title, agent_id, head, updated_at, n_messages,
  first_prompt(140 chars первого user-сообщения)}]} — все сессии, сортировка по updated_at DESC.
- chain <session> <agent> → {"messages":[{node,parent,role,content,tool_calls,tool_call_id,ts}]}
  oldest-first. role: user/assistant/tool(с tool_call_id). assistant с tool_calls = вызовы инструментов.
- Шлюз server.py: GET /list, GET /chain?session=X&agent=Y (оба обязательны!), /ping. Порт 8792.
- devinId во вкладке = session_id — фильтровать list по нему (fallback: показать все).
- Статуса жив/завершён в sqlite НЕТ — MVP-эвристика: updated_at моложе 15 мин = активный.
  Апгрейд на store-данные после доклада разведчика subagentRuns.
- jsbeautifier 2.0.3 установлен pip'ом; beautify.py гонит чанки в beautified/*.js —
  ЧИТАЕМЫЕ копии для разведки (позиции не совпадают с оригиналами — только для понимания).

## КРИТИЧНЫЕ ФАКТЫ ЦИКЛА (проверено 30.11 вечер)
1. Патчи подтверждены ЖИВЫ в файлах после перезапуска (Kt/Z/LL/SVT на месте, .bak целы).
   НО пункт Subagents в меню НЕ появился — модель меню неполная/неверна.
2. Скриншот пользователя: меню «+» показывает «Search tabs or enter a URL» и пункты
   Changes/Progress/Files/Browser/Terminal. В нём НЕТ даже штатных agents/todo/vscode —
   вероятно это ДРУГАЯ поверхность (new_tab overlay / контекстно-зависимое меню), не та,
   что питается от Kt/LL. НАДО ПЕРЕРАЗВЕДАТЬ: какой компонент рисует это меню и откуда
   его пункты. Якоря: строки «Search tabs or enter a URL»/«New tab» в чанках, xk/FL,
   доступность availableFixedTypes (фильтр $e: agents доступен когда ce true — может
   фильтры режут по контексту сессии!).
3. Пользователь общается ЧЕРЕЗ Devin Desktop — перезапуск клиента УБИВАЕТ нашу сессию!
   Сам перезапускать НЕЛЬЗЯ, только просить пользователя.
4. Решение пользователя: не отлаживать старое, строить API+плагин, отладка потом.
   Порядок одобрен: core/runtime-inject.js → core/patch.py → plugins/subagents-viewer →
   examples/hello-world → README → restore старого → apply нового → тест.
5. Разведка store завершена (PLAN.md): статусы finished/paused/title — нативно из
   subagentRuns, хук `_h` стор `mh` в WTP из chunk-app-initial-Dw3sH2jk.js (экспорты p/d).

## НОВАЯ ЗАДАЧА (30.11): рефакторинг в универсальное Tab API
Пользователь заказал разделение: core/devin-tab-api (патчер+window.DevinTabAPI мост) +
plugins/subagents-viewer (наш просмотрщик через registerTab) + examples/hello-world-tab +
README для open-source. ПЕРЕД работой показать структуру файлов и состав context.
АРХИТЕКТУРА МОСТА (решено, зафиксировано):
- Префикс типов плагинов: `dta_<id>`. Патч механизма, НЕ типов:
  1. Z/St сериализаторы: префикс-патч `if(e.type.startsWith(\`dta_\`))return e.type` перед switch
     — покрывает все будущие плагины одной правкой.
  2. ER: `if(e.type.startsWith(\`dta_\`))return a(e.type,(0,OR.jsx)(DTA_HOST,{tabType:e.type,devinId:t}))`
     перед switch — DTA_HOST универсальный хост, ищет плагин в реестре window.DevinTabAPI.
  3. Kt: экспонировать `window.__dtaKt=Kt` (инъекция после инициализации массива) —
     registerTab пушит живой массив. LL: патч ML на `LL.has(e)||e.startsWith(\`dta_\`)` (статично).
  4. mv fallback патч: label/icon через `window.DevinTabAPI.getTitle/getIcon(e)` — title из
     registerTab, i18n не трогаем вообще!
  5. Плагины ВШИВАЮТСЯ патчером в чанк при apply (renderer не читает ФС). Папка plugins/.
- context mount: {sessionId(=devinId), tabType}. Апгрейд: DTA_HOST имеет доступ ко ВСЕМ
  импортам чанка WorkspaceTabPanel (сторы, хуки) — позже расширить.
- registerTab API: {id,title,icon?(svg),mount(container,context)=>cleanup?,unmount?}.
- Старый хардкод-патч subagents УЖЕ В КЛИЕНТЕ (ждёт теста пользователем) — рефакторинг его
  ЗАМЕНИТ: restore + новая схема. Порядок: написать core+плагин → restore → apply новое → тест.

## ПАТЧ ПРИМЕНЁН (30.11) — все 8 правок в клиенте, .bak бэкапы созданы!
- patch-devin.py прогнан: B5(2), CDrY(2), ES(1), WTP(2: case+компонент), i18n(1) — всё ОК.
- subagents-component.js НАПИСАН: hook-free SVT, imperative DOM, fetch к 8792, две секции
  Активные(15мин эвристика)/Завершившие, чат с пузырями, tool_calls компактно, поллинг 5с,
  открытый чат не закрывается при завершении агента. Инъецирован в WTP перед export.
- Иконка yv — клон todo (Jt), подтверждено в beautified.
- Разведчик 43124d5a копает store-данные на beautified (фон). Старый 96319c4a — игнор/добьёт.
- СЛЕДУЮЩЕЕ: server.py в фоне + тест перезапуском Devin Desktop (пользователь руками).
  Смотреть: меню + → Subagents, вкладка открывается, список агентов, чат.
- Откат при проблемах: py patch-devin.py --restore

## СТАРЫЙ СТАТУС (patch-devin написан, якоря валидны) — историческая справка
- patch-devin.py НАПИСАН в корне проекта: 7 патчей + инъекция компонента, идемпотентный,
  .bak бэкапы, --restore, --check. Якоря ВСЕ 7 ПРОВЕРЕНЫ read-only прогоном — ОК уникальны.
  export{ в WorkspaceTabPanel — 1 шт, имя SVT свободно.
- ПРАВОК КЛИЕНТА ПОКА НОЛЬ — только проверка.
- Субагент 96319c4a копает структуру subagentRuns (фон, читай read_subagent).
- СЛЕДУЮЩИЙ ШАГ: написать subagents-component.js (React-компонент SVT: fetch к шлюзу
  пока что, смена на store-данные после отчёта разведчика; UI: две секции Активные/
  Завершённые, чат, поведение по PLAN.md п.4) + ext/server.py шлюз. Потом py patch-devin.py
  и тест-цикл с перезапуском Devin.
- РЕШЕНИЕ по компоненту SVT: НЕ использовать React-хуки (их минифицированные имена в чанке
  не подтверждены). Пишем hook-free: SVT возвращает (0,OR.jsx)(`div`,{ref:el=>el&&SVM(el,devinId),
  className:`flex h-full min-h-0 flex-1 flex-col overflow-y-auto`}) — callback-ref монтирует
  ИМПЕРАТИВНЫЙ DOM: fetch к шлюзу, innerHTML-рендер, setInterval-поллинг 5с, cleanup не нужен
  (div умрёт с DOM). Это robust и self-contained, не зависит от хук-импортов. OR — jsx-runtime
  экспорт внутри WorkspaceTabPanel (подтверждён в ER). Формат чата — из ext/extension.js chatHtml.
  UI: сверху список агентов (2 секции: Активные/Завершённые), клик → чат ниже/вместо списка,
  кнопка «назад». Открытый чат завершённого НЕ закрывается (требование пользователя).

## Стиль пользователя
Русский, мат в разговоре норм, в артефактах чисто. Не программист — объяснять просто.
Финальные отчёты — человекопонятные (правило в global_rules).

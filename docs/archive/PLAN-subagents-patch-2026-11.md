# PLAN.md - нативная вкладка Subagents в Devin Desktop (детальный план патча)

Статус: план одобрен пользователем 30.11.2026, правки клиента НЕ начаты.
Дополнение пользователя: данные брать из клиента/бэкенда если возможно (не из sqlite),
живые и завершённые субагенты разделяются, юзера не выкидывает из открытого чата.

## 1. Модель жизненного цикла вкладки (разведка завершена)

Все имена минифицированные. Файлы - в
`C:\Users\1\AppData\Local\Programs\Devin\resources\app\out\vs\workbench\devin-webapp-host\assets\`.
Checksums в product.json покрывают ТОЛЬКО entry-файлы - assets/chunk-*.js патчить безопасно.

### Цепочка «клик в меню → рендер»

1. **Каталог типов меню** - массив `Kt` в chunk-app-initial-B5_wt4rw.js (lazy-init в `on()`,
   export `t`; в EmbeddedSession импортирован как `ES`):
   `Kt=[diff,worklog,browser,ios_simulator,android_emulator,vscode,agents,segmentation,todo,findings,scan_findings,bulk_scan,connection_schedule,board,campaign,migration_plan,artifacts]`
   Фильтр availableFixedTypes ($e в EmbeddedSession @250982): неизвестный тип проходит
   (финальная ветка тернарника = true).
2. **Predefined-гейти** в chunk-EmbeddedSession-kA4_l85J.js @146836:
   `LL=new Set([worklog,vscode,browser,diff,agents,todo])`, `ML(e)=LL.has(e)`.
   onSelect меню: `if(ML(e)||RL.has(e)) d({type:e},{source:'add_tab_menu'})` -
   тип НЕ в LL/RL и нет в custom-map → клик мёртвый. subagents ОБЯЗАТЕЛЬНО в LL.
3. **openTab** = `Pt()` в B5_wt4rw (export `w`): нормализация `Ou` (тривиальна - только
   vscode дополняет ephemeral), добавление `Ru` (@70772 в CDrYMU1w): БЕЗ фильтрации типов,
   ключ через `Z(tab)`, дубликаты заменяются, insert с placement.
4. **Tab-объект singleton**: `{type:'subagents'}` - плоский, без полей.
5. **Сериализаторы ключей (ДВА, оба без default - обязательны к патчу)**:
   - `Z` в chunk-app-initial-CDrYMU1w.js @65927 (export `jo`): singleton-типы `return e.type`.
   - `St` в B5_wt4rw (export `r`): то же для URL ?tab= и сравнений.
   Патч: добавить `case\`subagents\`:` в singleton-группу обоих.
6. **Реестр label/icon** - объект `yv` в CDrYMU1w @163373 (36 типов), lookup `mv`, обёртка
   `_v` (export `dn` = Pf). Fallback неизвестного: `{label:type, icon:null}` - не ломается.
7. **Рендер-диспатч** - `ER` в chunk-WorkspaceTabPanel-CRA66djp.js @~374800 (export `t`,
   в SessionPane импортирован как `yt`):
   `switch(e.type){...case\`agents\`:return a(\`agents\`,(0,OR.jsx)(nM,{devinId:t}));...default:return null}`
   где `a(type,children)=(0,OR.jsx)(Lm,{tabType:type,children})` - обёртка.
8. **Сериализация/восстановление** - state machine `Wt` в B5_wt4rw: сохранение debounced
   через `q(e,tabs,...)`, восстановление фильтрует ТОЛЬКО shell - неизвестные типы
   переживают перезапуск.

## 2. Данные субагентов - НОВАЯ РАЗВЕДКА (по требованию пользователя)

### Найдено в renderer-store
`transcript.subagentRuns` - Map-like в сторе транскрипта (chunk-WorkspaceTabPanel):
- `Fh(n.subagentRuns, agentId)` → объект с полями `.title` и `.finished` (bool)
- `latestTodoEventsByAgentId` - todo-события по агентам, `__root__` = главный агент
- Используется для виджета задач: `e==='__root__'||Fh(...)?.finished===!1` - проверка «жив ли»
ВЫВОД: renderer УЖЕ знает список субагентов, их названия и статус жив/завершён -
синхронизация running/finished доступна БЕЗ sqlite!
### Прорыв разведки (зафиксировано до компакшна!)
- chunk-app-initial-uje9IjdX.js: в проекции транскрипта есть ВЕТВЛЕНИЕ
  `...k?{nestSubagentRuns:!0}:{subagentRuns:e}` - события субагентов это СОБЫТИЯ ТРАНСКРИПТА,
  которые либо вкладываются (nest) в ленту родителя, либо отдаются отдельной картой subagentRuns.
  ВЫВОД: сообщения субагентов УЖЕ в renderer! python-шлюз скорее всего не нужен вовсе.
- chunk-app-initial-C3adUmoo.js: событие `subagent_started` имеет {agent_id, title, finished,
  failed}; status completed→finished, failed→finished+failed.
- chunk-app-initial-v6ugwNKE.js: проекция транскрипта содержит `subagentRuns:yc` среди прочего
  (devinMessages, latestTodoEventsByAgentId и т.д.).
- СЛЕДУЮЩИЙ ШАГ разведки: структура subagentRuns-проекции - как выглядит один run
  (поля events/messages?), как получить из стора в компоненте (хук _h/selector),
  что такое nestSubagentRuns (режим вложенности - возможно сообщения ВЛОЖЕНЫ в run-объект!).
  Копать: uje9IjdX вокруг nestSubagentRuns и v6ugwNKE вокруг `yc`.
- Деталь: в uje9IjdX @91290 видно - `{subagentRuns:e}` где e=devinId это ОПЦИЯ проекции
  транскрипта (projection options), рядом nestSubagentRuns:!0 при некоем флаге k=Lu(w).
  Проекция собирается через owner=T(t,s), projection - кэш в WeakMap. Селекторы компонентов:
  `_h(e=>e?.transcript.subagentRuns)` / `tg(e=>e?.transcript.X)` - хук доступа к стору.
  Разведку subagentRuns-структуры делегировано субагенту (см. STATE.md).

### Не выяснено (первый пункт следующей разведки)
- Содержит ли subagentRuns/транскрипт сами СООБЩЕНИЯ чатов субагентов или только метаданные.
  Кандидаты: события транскрипта с agentId, transcript.events filtered by agent.
  Искать: `subagentRuns` определение (где заполняется), `.messages`/`events` рядом,
  `Fh=` определение, как worklog/agents-вкладка nM рендерит субагентов (она уже показывает
  child sessions!). nM - компонент agents-вкладки в WorkspaceTabPanel - РАЗОБРАТЬ: возможно
  вся нужная data-подписка уже там.
- Если сообщений в renderer нет → гибрид: статусы из стора, тексты чатов из python-шлюза
  (extractor.py) - шлюз остаётся запасным вариантом.

### Вердикт разведки данных (субагент 96319c4a, подтверждено частично)
- subagentRun в проекции - ТОЛЬКО метаданные {agent_id,title,finished,failed}, сообщений НЕТ.
- Субагент = ОТДЕЛЬНАЯ сессия со своим sessionId; чат доступен только через неё.
- ВЫВОД: python-шлюз (extractor→sessions.db) остаётся источником текстов чатов. Верно выбран путь!
- АПГРЕЙД позже: статусы finished брать из store (`dl($h,e=>e?.transcript.subagentRuns)`),
  хук/стор доступны в чанках под локальными именами - виджет xR в WorkspaceTabPanel @372717
  читает .finished. Для MVP - эвристика 15 мин по updated_at.
- Не докопано (якоря для python-срезов): fixtures-DSOFkxsD стр.188 subagent_started поля;
  v6ugwNKE стр.3 как строится yc; uje9IjdX стр.7 ~91290 опции проекции; SessionPanes стр.2
  subagent_session - откуда UI берёт sessionId субагента (возможен НАТИВНЫЙ переход в сессию
  субагента вместо своего чата - альтернативный UX!).

### Разведка store - финальные факты (субагент 43124d5a, детально)
- transcript.subagentRuns = {runsById, latestRunByAgentId, order}; run = {runId, agentId,
  title, profile, finished, failed, paused?, summary?, actions[], actionsTruncated, startedAtMs}.
- actions - до 200 записей {key(=eventId), label, timestampMs, eventType, messageIndex};
  для agent_thought/agent_message/user_message label = ПОЛНЫЙ текст; tool_call - только заголовок.
- Полные события субагента: nested-режим ленты - children события subagent_started (полные item'ы!).
- Хук-подписка: экспорт `p` чанка chunk-app-initial-Dw3sH2jk.js (в WTP импортирован как `_h`),
  стор - экспорт `d` того же чанка (в WTP = `mh`). Форма: `_h(t=>t?.transcript.subagentRuns)`.
- Lookup: gc (=Fh в WTP) - latest run по agentId. `__root__` - корневой агент.
- Для Tab API: context может включать live-статусы через hook-хелпер - DTA_HOST внутри WTP
  имеет доступ к _h/mh импортам! Реализуем в context.storeReader позже.

## 3. План патча (5 файлов, 6+ инъекций)

### A. chunk-app-initial-B5_wt4rw.js
1. В `Kt` массив добавить `,\`subagents\`` перед закрывающей скобкой.
   Якорь: `,\`migration_plan\`,\`artifacts\`]`.
2. В `St()` сериализатор добавить `case\`subagents\`:` в singleton-группу.
   Якорь: `case\`migration_plan\`:case\`artifacts\`:case\`connection_schedule\`:case\`bulk_scan\`:return e.type`
   → вставить `case\`subagents\`:` перед `return`.

### B. chunk-app-initial-CDrYMU1w.js
3. В `Z()` сериализатор - то же: `case\`subagents\`:` в singleton-группу (та же строка-якорь
   паттерна, но в этом файле: `case\`connection_schedule\`:case\`bulk_scan\`:return e.type`).
4. В `yv` реестр добавить запись после `agents:{...}`:
   `subagents:{labelKey:\`sessionTabs.subagents\`,icon:<та же иконка что у agents>,
   contentClassName:\`mt-2 overflow-y-auto\`}` - иконку скопировать из записи agents в yv.

### C. chunk-EmbeddedSession-kA4_l85J.js
5. В `LL` Set добавить `,\`subagents\``.
   Якорь: `new Set([\`worklog\`,\`vscode\`,\`browser\`,\`diff\`,\`agents\`,\`todo\`])`.

### D. chunk-WorkspaceTabPanel-CRA66djp.js
6. В `ER` switch добавить перед/после case agents:
   `case\`subagents\`:return a(\`subagents\`,(0,OR.jsx)(SVT,{devinId:t}));`
   Якорь: `case\`agents\`:return a(\`agents\`,(0,OR.jsx)(nM,{devinId:t}))`.
   Имя компонента SVT - проверить что не занято в файле!
7. Компонент SVT дописать в конец файла ПЕРЕД export statement. Нативный React
   (через (0,OR.jsx) / React.createElement аналоги из импортов чанка).
   UI: список субагентов слева/сверху, чат выбранного справа; две секции -
   «Активные» и «Завершённые» (см. требования ниже).

### E. chunk-entry-host-editor-mode-menu-YBFbD6R1.js (en-локаль, 2.6MB)
8. В объект sessionTabs добавить `subagents:\`Subagents\``.
   Якорь: строка `worklogDescription:\`Understand Devin's history and actions\`` -
   найти ближайший ключ agents/progress в том же объекте, вставить рядом.
   ВНИМАНИЕ: убедиться что попадаем именно в объект sessionTabs, не в другой namespace.

## 4. Поведение UI (требования пользователя)

- **Две секции внутри вкладки**: «Активные» (живые субагенты) и «Завершённые».
  Живой субагент завершается → карточка переезжает в «Завершённые» при следующем
  обновлении данных, БЕЗ выкидывания юзера.
- **Открытый чат не закрывается**: если юзер читает чат субагента, который завершился -
  чат остаётся открытым сколько угодно. Юзер сам уходит назад к списку → субагент
  теперь показывается в секции «Завершённые».
- **Выбор субагента**: клик по карточке → чат. Назад → список.
- Статусы жив/завершён - из transcript.subagentRuns (нативная синхронизация!).
- Тексты сообщений - из стора если найдутся (разведка п.2), иначе python-шлюз.

## 5. Патчер patch-devin.py (в корне проекта)

- Идемпотентный: проверка маркера `subagents` в каждом файле перед правкой;
  уже есть → skip с сообщением.
- Бэкапы `.bak` один раз (не затирать существующий .bak!).
- `--restore`: копирует .bak обратно.
- Якоря на уникальные строки, не на хеши - переживает часть обновлений.
- Якорь не найден → пропуск файла с честным предупреждением, НЕ частичный патч файла.
- Отчёт по каждому файлу: patched / already / anchor-missing.
- После обновления Devin - просто перезапуск патчера.

## 6. Python-шлюз (если сообщения не найдутся в renderer)

- `ext/server.py`: http.server на 127.0.0.1:PORT (порт 8792 или первый свободный из диапазона),
  GET /list → extractor list json, GET /chain?agent=X → chain json.
  CORS: Access-Control-Allow-Origin: * (renderer - браузерный контекст).
- Автостарт: планировщик задач Windows (schtasks) или ярлык в автозагрузке - решить позже.
- Кэширование: chain не перечитывать каждый раз целиком (85 хопов × N агентов).

## 7. Тест-цикл

1. Патч → полный перезапуск Devin Desktop (не hot-reload - чанки кэшируются).
2. Открыть сессию с субагентами → меню «+» → пункт Subagents.
3. Проверить: вкладка открывается, список агентов, чат, живой/завершённый переезд,
   переживает ли вкладка перезапуск клиента.
4. DevTools renderer (если доступны) - консоль ошибок.

## 8. Риски (честно)

- Обновление Devin переминифицирует чанки → часть якорей отвалится. Патчер скажет какие.
  Лечится повторной мини-разведкой diff'ом.
- Если сериализация вкладок валидируется на сервере - вкладка может не пережить перезапуск
  (не проверено; восстановление фильтрует только shell - вероятность низкая).
- Сообщения субагентов может не оказаться в renderer-store → python-шлюз обязателен.

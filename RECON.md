# Разведка клиента Devin Desktop для патчера вкладки (субагент d8de065f + мои извлечения)

## Реестр типов вкладок — НАЙДЕН И ПРОЧИТАН
Файл: out\vs\workbench\devin-webapp-host\assets\chunk-add-tab-menu-DJb4zus7.js (5632 байта, 1 строка)
Полная копия сохранена в _menu_chunk.js проекта.
Реестр (объект X): {progress, shell, vscode, browser, diff, agents, citations, todo}
каждый вида `тип:{labelKey:`ds.tabs.X`,icon:jsx(иконка)}`.
Меню имеет концепцию PredefinedTab (системные) и CustomTab (динамические, как PR#).
При выборе: onSelect(тип) — downstream в EmbeddedSession/SessionPage создаёт tab-объект.

## Ключевые файлы
- chunk-EmbeddedSession-kA4_l85J.js — ЦЕНТР: табы как массив объектов {id}, activeId,
  updateTabs/removeTab, обработка subagent_started событий, PTY. Здесь вкладки живут.
- chunk-SessionPage-CdNnRkee.js — сборка страницы сессии.
- chunk-SessionPane-By43gyer.js — кандидат на type→component рендер.
- out\vs\workbench\devin-webapp-host\index.js — entry, ПОД CHECKSUM, не трогать.

## CHECKSUMS — хорошая новость
product.json checksums покрывают ТОЛЬКо entry-файлы (index.js, workbench.desktop.main.js…).
Хешированные assets/chunk-*.js НЕ покрыты — патч чанков не триггерит "corrupt installation".
Гарантия не абсолютная, но по видимому механизму чисто.

## Архитектура вкладок (важно!)
Вкладки = объекты состояния в массиве, не строковый enum. Menu-only патч = мёртвый.
Для живой вкладки нужно: 1) тип в реестре 2) создание tab-объекта в onSelect
3) renderer branch 4) сериализация/восстановление.

## Оценка векторов (от разведчика)
- Новый first-class тип: тяжёлый реверс минифицированного React-графа.
- РАЗУМНЫЙ вектор: переиспользовать browser tab / CustomTab / ?tab= механизм.
  Browser-вкладка уже открывает произвольный URL в нативной вкладке — половина мечты уже есть.

## Следующие извлечения (byte-slice, файлы большие — точечно)
1. EmbeddedSession: вокруг PredefinedTab/onSelect — как тип становится tab-объектом
2. SessionPane-By43gyer: type→component маппинг (рендер)
3. Как browser-вкладка получает URL — если можно открыть browser tab на file:// или localhost,
   вся мечта реализуется БЕЗ глубокого патча: сервер-шлюз к extractor.py + browser tab.

## Структура chat_message (экстрактор, напоминание)
subagent_heads: (session_id, agent_id, chain_node_id=ГОЛОВА). Ход назад по parent_node_id
до первого role=user. extractor.py в ext/ — рабочий, list/chain.

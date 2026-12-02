# AGENTS.md - devin-toolkit

## Скиллы обязательны к применению

В проект установлена коллекция agent-skills (`.devin/skills/`, 27 штук). Перед любой
нетривиальной задачей проверяй, подходит ли скилл, и вызывай его инструментом `skill`.
Не реализуй напрямую, если скилл применим - следуй его процессу полностью, не частично.
Подходят несколько - вызывай все релевантные параллельно.

### Интент → скилл

- Новая фича / функциональность → `spec-driven-development`, затем `planning-and-task-breakdown` + `incremental-implementation` + `test-driven-development`
- Баг / неожиданное поведение / «сломалось» → `debugging-and-error-recovery`
- Ревью кода или диффа (в т.ч. перед коммитом/мержем) → `code-review-and-quality`
- Рефакторинг / упрощение работающего кода → `code-simplification`
- Проектирование API / протоколов / границ модулей → `api-and-interface-design`
- UI вкладок и любой фронтенд → `frontend-ui-engineering` (+ `accessibility-engineering` для a11y-аудитов)
- Рискованные / необратимые решения, высокие ставки → `doubt-driven-development`
- Коммиты, ветки, релизы, версии, чейнджлог → `git-workflow-and-versioning`
- Публикация / запуск в продакшн → `shipping-and-launch`
- Логирование, метрики, диагностика продакшн-поведения → `observability-and-instrumentation`
- Документирование решений, ADR → `documentation-and-adrs`
- Миграции, удаление старых систем → `deprecation-and-migration`
- Производительность → `performance-optimization`
- Безопасность, аудит, ввод пользователя → `security-and-hardening`
- Неясный/недоопределённый запрос → `interview-me`
- Идея требует проработки → `idea-refine`
- Старт сессии, выбор скилла → `using-agent-skills`

### Жизненный цикл задачи

DEFINE (spec-driven-development) → PLAN (planning-and-task-breakdown) →
BUILD (incremental-implementation + test-driven-development) →
VERIFY (debugging-and-error-recovery) → REVIEW (code-review-and-quality) →
SHIP (shipping-and-launch)

### Материалы коллекции

- Персоны (роли для субагентов): `.devin/agents/`
- Паттерны оркестрации и матрица решений: `.devin/references/`
- Правило композиции: оркестратор - пользователь или основной агент; персоны не вызывают
  других персон. Много-персонный паттерн - только параллельный fan-out со сведением
  результатов (например code-reviewer + security-auditor + test-engineer перед релизом).

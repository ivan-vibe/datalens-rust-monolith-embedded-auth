# Аудит кода: результаты и исправления

Первичный аудит (clippy + ручной просмотр hot-path'ов + дифференциальные тесты) нашёл
дефекты; все пункты ниже исправлены в этом репозитории и проверены. Оставшиеся пункты —
архитектурные (размер модулей) и стилевые clippy-предупреждения, не влияющие на поведение.

## Безопасность / конфигурация — исправлено

1. **`AUTH_ENABLED` теперь fail-closed.** Не задан → считается включённым. В
   `MONOLITH`-профиле старт дополнительно проверяет конфигурацию и **падает с exit 2**,
   если auth включён, а `AUTH__TYPE!=NATIVE`, `US_MASTER_TOKEN` или `AUTH__JWT_KEY`
   пустые. Явный dev-режим — только `AUTH_ENABLED=0`.
2. **Debug-эндпоинты fail-closed.** `require_debug_admin` (`src/data_direct.rs`) при
   отсутствии in-process auth состояния отвечает `503`, если `AUTH_ENABLED` не выключен
   явно. Раньше незаданный `AUTH_ENABLED` открывал `/debug/*`.
3. **Убраны дефолтные мастер-токены.** Fallback `"us-master-token"` из
   `control_api.rs`, `engine_main.rs`, `ui_api.rs`, `meta_api.rs`, `meta_manager.rs`
   заменён на пустое значение; при включённом auth старт требует явный токен.

## Функциональные — исправлено

4. **`MOD(...)`: текст ошибки** теперь `Unknown 2-argument function or operator MOD`
   (арность считается по исходной формуле, а не по переведённому выражению) — совпадает с
   Python, включая код `ERR.DS_API.FORMULA.TRANSLATION.UNKNOWN_FUNCTION`.
5. **Валидатор формул больше не инвалидирует весь пакет `updates`.** На ошибочном пути
   каждый патч валидируется отдельно; в ответе `valid=false`/`string`-fallback получает
   только проблемное поле, здоровые поля сохраняют свои типы (совпадает с Python).
6. **`CONCAT(...)` и другие string/boolean-формулы** классифицируются как `DIMENSION`,
   а формулы со ссылками на агрегированные поля (например pivot-поле `abs-retention` со
   строковым результатом) — как `MEASURE`. Реализован рекурсивный анализ дерева формулы
   (`formula_has_aggregate`) вместо доверия полю `type` из UI.
7. **Граница API/storage-формы датасета** закреплена: API отдаёт `left/right/type`,
   `stored_dataset_data` конвертирует в US-storage `left_part/right_part/condition_type`
   и обратно. Проверено: после native-save Python-сервис читает датасет, chart parity 57/57.

## Мёртвый код / качество — исправлено

8. Удалён неиспользуемый `dataset_schema` в `pipeline.rs`.
9. Упрощены одинаковые ветки в `graph_engine.rs` (`date_axis_value`, `format_category`).
10. Убраны неиспользуемые переменные в `gravity_tree.rs` / `gravity_scatter.rs`.
11. `vendor/us-rust/src/logging.rs`: ошибка отправки в лог-канал больше не игнорируется
    (пишется предупреждение в stderr).
12. Применён `cargo clippy --fix` для machine-applicable предупреждений; оставшиеся —
    стилевые (`too_many_arguments`, `type_complexity` и т.п.), не дефекты.

## Проверка после исправлений

* `cargo test --release` — **136 passed**;
* chart payload parity против DataLens v2.9.0 — **57/57**;
* control-api parity — 15/16 (известный unordered `replacement_types`), auth parity — OK,
  editor/control-plane smoke — OK;
* дифференциальные кейсы редактора формул: `MOD`, `CONCAT`, unknown field, batch с одним
  битым полем, string-формула с агрегатом, редактирование существующего поля — ответы
  native и Python совпадают (статус, код, `data_type`, `type`, `valid`, `component_errors`);
* fail-closed старт: `MONOLITH=1` без auth-конфигурации → exit 2 с сообщением
  `fatal: AUTH_ENABLED is on but AUTH__TYPE=…`.

## Осталось (не дефекты)

* `src/pipeline.rs` (~8k строк) и `src/pivot_engine.rs` (~5k) — большие модули, кандидаты
  на разбиение по доменам; поведение стабилизировано тестами parity.
* Часть clippy-предупреждений стилевые; CI их не блокирует.

## Второй проход: авторизация (2026-11-16) — исправлено

Найдены более серьёзные дыры, чем в первом аудите:

1. **Обход прав записи в control-api.** `require_user` проверял только *наличие* заголовка
   `Authorization`/`Cookie`, а записи в US шли с service/master-токеном. Запрос с
   `Authorization: Bearer garbage` мог создать/изменить/удалить датасет или соединение.
   Исправлено: JWT валидируется (auth-rs публичный ключ), а записи идут через **публичные**
   US-маршруты `/v1/entries...` с заголовками пользователя, без master-токена — US сам
   проверяет editor-права. Проверено: viewer получает `403 ACCESS_SERVICE_PERMISSION_DENIED`,
   admin создаёт/меняет/удаляет датасет, anonymous/bogus → `401`.
2. **Сервисные `/private/*` маршруты были доступны с LAN.** В монолите `/private/entries/...`
   (US master-token) и в auth-rs `/private/v1/management/users/...` (MASTER_TOKEN) отвечали
   любому хосту сети при предсказуемых токенах — включая создание пользователей и запись
   записей US. Итоговое решение: auth-rs пускает свои `/private/v1/*` только с loopback;
   US `/private/*` защищён **случайным** мастер-токеном из `deploy/bootstrap.sh` (UI-контейнер
   обязан ходить туда из своей сети — иначе не резолвятся tenant-настройки и UI отдаёт 500),
   поэтому в compose токен не предсказуем, а для публичной экспозиции его нужно ротировать.
3. **Ошибки US 401/403 превращались в 500** при записи — теперь пробрасываются с исходным
   статусом и кодом (`ACCESS_SERVICE_PERMISSION_DENIED`).
4. **Последствие проверки:** private-POST до фикса испортил demo-датасет `cohorts`; он
   восстановлен к исходной ревизии 1.39.

Остаточные риски (документированы, не исправлены кодом): демо-логин `admin/admin`; мастер-
токены в dev-env предсказуемы (private закрыт loopback'ом — для интернет-экспозиции ротировать);
нет rate-limit на `/signin`; debug-маршруты требуют admin-роль, но доступны с LAN при её
наличии; рекомендовано ставить reverse-proxy с TLS/лимитами и менять пароли.

Проверено после исправлений: chart parity 57/57, control parity 15/16, auth parity OK,
editor/control-plane smoke OK, cargo test 136; viewer-write 403; LAN `/private/*` 403;
anonymous `/api/v1/*` 401; `/api/run` без токена → 427 с вложенным 401.

## Проверка развёртывания с нуля (2026-11-16)

`./deploy/cluster.sh up` на macOS (Apple Silicon, Docker Desktop): bootstrap секретов →
сборка образа monolith → 3 контейнера healthy (postgres, monolith, ui) →
`http://localhost:8091` 200, `https://localhost:8092` HTTP/2 200, `/signin` 200,
chart parity против Python-референса **57/57**. В ходе прогона найдены и исправлены:
отсутствующий `AUTH_TOKEN_PUBLIC_KEY` у монолита (US отвечал `Unauthorized access` на
пользовательские данные после логина) и шумный healthcheck Postgres (`pg_isready` без `-d`,
FATAL каждые 5 секунд).

## Третий проход: сеть, tenant и brute-force (2026-11-21) — исправлено

Сравнение с security-срезом v101–v103 (`new-test-monilte-v9`) показало, что его код у нас
уже есть (`us_direct`, `data_direct`, `engine_main`, query-cache, auth), но оставались
деплой-разрывы:

1. **`/private/*` пускал любой частный адрес.** Было `loopback + RFC1918 + link-local`;
   теперь по умолчанию только loopback, а контейнерная сеть добавляется явным
   `DL_PRIVATE_API_ALLOWED_CIDRS` (CIDR-список). В compose это `172.16.0.0/12` (UI-контейнер
   на bridge), публичный порт остаётся `127.0.0.1:8099`. Нативный запуск выставляет список
   через `run-native.py`. Для реального интернет-деплоя токен всё равно должен быть случайным.
2. **`cluster.sh up` больше не стартует на демо-токенах.** Если `deploy/secrets/
   compose.secrets.yml` ещё нет, первый `up` сам вызывает `deploy/bootstrap.sh`: генерируются
   PS256-ключи и случайные `US_MASTER_TOKEN`/`AUTH_MASTER_TOKEN`. `DL_SKIP_BOOTSTRAP=1`
   оставляет старое поведение для отладки.
3. **Control-api принимал чужой tenant.** `x-dl-tenantid` теперь проверяется в
   `require_authenticated_user` после валидации JWT (403 `TENANT_MISMATCH`) и **не**
   форвардится в US: `user_headers`/`public_user_headers` всегда подставляют tenant деплоя.
   Раньше `GET /api/v1/datasets/...` с `x-dl-tenantid: evil` отвечал 200.
4. **Нет throttling на `/signin`.** Добавлен in-memory лимит: 10 неудач на логин и 50 на IP
   за 5 минут (настраивается `AUTH_SIGNIN_MAX_ATTEMPTS`, `AUTH_SIGNIN_IP_MAX_ATTEMPTS`,
   `AUTH_SIGNIN_WINDOW_SECS`). Ответ — 429 `AUTH.TOO_MANY_ATTEMPTS` с `Retry-After`;
   успешный вход очищает счётчик логина, но не IP (не даёт сбросить spray одним валидным
   аккаунтом). Для нескольких инстансов нужен общий store, здесь процесс-локальный лимит.
5. **Порт редактирования DSN из v9:** ошибка connect теперь содержит DSN с заменённым
   паролем (`user:***@host`), а не теряет контекст. Пароль в лог не попадает.
6. **Security-регрессия:** добавлен `scripts/security_smoke.py` (`make security-smoke`) —
   адаптация v9-чеклиста без записи в БД: debug 401/200, отсутствие секретов в `/debug/cache`,
   cache-инварианты, tenant-спуф на engine и control-api, malformed id, `/private` без токена,
   429 на серию неверных логинов.

Остаточные риски: несколько auth-инстансов требуют общего rate-limit store; случайные
master-токены генерируются только при `cluster.sh up`/`bootstrap.sh` (ручной запуск бинарника
с дефолтными env остаётся на ответственность эксплуатации); `admin/admin` — менять пароль.

## Поля датасета: редактор, сохранение, удаление (2026-11-21)

Найдены и исправлены два дефекта редактора, не связанных с auth:

1. **Прямые поля получали `guid` из имени колонки** (`retailAmount`, `brandName`).
   UI-редактор разрешает только `[a-z0-9_-]{1,36}`, поэтому при редактировании показывал
   «Invalid id format» и не давал сохранить имя/формулу. Новые прямые поля теперь получают
   UUID. Для уже сохранённых полей API отдаёт стабильный валидный `new_id` (редактор его
   принимает), но хранимый `guid` не меняется — ссылки чартов на старые id не рвутся;
   `new_id` вычищается перед сохранением.
2. **Удалённое прямое поле возвращалось** на следующей валидации: `materialize_source_fields`
   заново создавало поле для каждой колонки источника. Теперь для уже существующего аватара
   недостающие колонки добавляются только при явном `refresh_source`; обычная валидация
   сохранённого датасета удалённые поля не воскрешает.

Проверено live: правка title/формулы сохраняется и читается после PUT; удаление прямого и
формульного поля сохраняется и не откатывается повторной валидацией.

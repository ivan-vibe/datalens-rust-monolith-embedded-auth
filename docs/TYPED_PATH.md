# Typed fast paths (pivot / graph / table / geo)

Цель — не строить промежуточное `serde_json::Value`-дерево на горячем пути
`/api/run` и сериализовать ответ прямо в буфер `raw_envelope::Envelope`.

## Pivot (v0.1.4)

- Вход: `data_direct::pivot_typed` → `dl_api::dto::PivotResponse` (без `to_value`);
  HTTP/mock-путь остаётся на Value.
- Сборка: `pivot_engine::build_data_view_typed` → `pivot_view::PivotView`
  (head / rows / footer, типизированные ячейки, ручной `Serialize`).
- Конверт: `pivot_engine::write_envelope` через `raw_envelope::Envelope`.
- Покрыто: плоские и вложенные колонки, totals/subtotals/footer, sparklines,
  colors/annotations/background/bars, Measure Names в rows, Measure Values (rows),
  markup/tree, nullMode `as-0`, hierarchy (через `expand_hierarchies_for_typed` в pipeline),
  typed shared-настройки (`NumberFormat`, `SimpleField`), компактный CSS,
  прекомпилированные BarPlan/SparklinePlan, O(1) группировка column-head.
- Fallback: только невалидные/малформные ответы (пустые cell-векторы, неизвестные
  legend id, mismatch `row_dimension_headers`), а также hierarchy при прямом вызове
  `build_data_view_typed` с неразвёрнутым shared.

### Замеры (200×24, 4800 value-ячеек, без БД, build+serialize)

| сценарий | legacy | typed |
|---|---:|---:|
| simple | ~36 ms | ~2 ms |
| nested columns | 32–48 ms | 1.5–4 ms |
| mock flat | ~35–55 ms | ~2–6 ms |
| colored + bars | ~235–380 ms | ~150–250 ms |

Игнорируемые тесты: `measure_pivot_fast_path`, `measure_mock_pivot_fast_path`,
`large_nested_columns_response`, `measure_colored_bars_fast_path`.
Запуск: `cargo test --release pivot -- --include-ignored --nocapture`.

## Graph

`graph_view` + typed gate для простых line/area/column; ответ пишется в
`raw_envelope::Envelope`. Остальные типы — Value fallback. Убраны полные клоны
response / graphs / request.body / d3_area / gravity_bar; `finish` принимает
`&mut GraphPrepared` и переносит тела запросов в sources.

## Table

Typed-таблица включена по умолчанию (`TABLE_TYPED=0` — opt-out).
`StreamTableData::write_raw_json` пишет data прямо в буфер конверта, без
`RawValue`/`TableEnvelope`; `TableRow { data, legend }` — без упаковки строк в Value.
Колонки со sparkline идут через typed: `type: "sparkline"` в head, view-опции
(`limitToColumn`, `showDelta`, слои, `secondaryTitle`, …), форматирование/`dateFormat`,
значения и `dates` из `sparkline_series`, `maxPoints`, второй слой с выравниванием
по датам и нулям, сырой array/строковый array fallback, сортировка строк по
`sortGuid`/`sortDirection` (с приоритетом chart-level `sort`). Строковые
sparkline-ячейки пишутся прямо в буфер, без per-cell `Value`-объекта.
Fallback на legacy: `TABLE_TYPED=0`, а также включённая sparkline-колонка с
неизвестным ключом `sparklineSettings` (typed-путь покрывает allow-list ключей).
Ручной writer возвращает `Result`; ошибка откатывает ключ и даёт прежний пустой fallback.

Замер (`measure_table_sparkline_legacy_vs_typed`, 200×5, 24 точки, combo +
secondary + row sort, release, 3 прогона): legacy 1.315–1.601 ms, typed
0.296–0.387 ms — 4.1–4.5× быстрее (≈1.0–1.2 ms экономии), build+config+serialize.
Игнорируемый тест; запуск:
`cargo test --release measure_table_sparkline_legacy_vs_typed -- --ignored --nocapture`.

## Geo

Typed input (`result_typed`) без `to_value`; размер ответа из `outcome.json_len`;
config/highcharts пишутся через `Envelope` без промежуточных String; убраны клоны
`request.body` и др. `build_data` geo по-прежнему Value (кандидат на следующий шаг).

## Проверка

`cargo test --release` — 227 passed, 8 ignored (на момент релиза v0.1.4).

# Script directives

Status: **implemented** (`src/script.rs`), except what §9 and §11 mark as
not yet: the dry run, the "how much is ahead" count, a variable's value
on hover.

ClickHouse has no procedural language of its own (unlike Oracle's PL/SQL or
PostgreSQL's PL/pgSQL), yet work there often needs loops: the same
`INSERT … SELECT` over tables split by number (`events_0` … `events_15`) or by
date (`events_20261101`), `OPTIMIZE` over every table that matches, waiting
for mutations to finish. Directives cover that without leaving SQL: variables,
lists, dictionaries, loops and a little output, written in comments, so the
script stays SQL — highlighting, hints, formatting and other tools all keep
working, and a tool that doesn't know directives just skips them.

```sql
-- @set day = '2026-11-01' | date yyyy-mm-dd

-- @for i in 0 .. 15
insert into agg_daily
select toDate(ts), count() from events_&i where toDate(ts) = :day group by 1;
-- @print('shard ', i, ' done')
-- @end for
```

## 1. Where directives go

A directive is a line comment whose text starts with `@`:

```sql
-- @set x = 1
--@set x = 1          -- the space after -- is optional
-- @set x = 1 -- why  -- after the directive, " -- " starts a comment again
```

One directive per line. A directive line holds nothing but the directive
(no SQL before it on the same line). Everything else in the script is SQL
and runs as usual; SQL between `@for` / `@while` and its `@end` is the loop's
body and runs on every pass.

Directives work in a tab's script and in notebook cells. A loop opened in a
cell ends in the same cell.

A script runs as one when it's run whole (Run script) or a part of it is
picked and run; Run statement (one statement under the cursor) runs that
statement alone, its variables asked for as before. In a notebook, once
any cell has a directive every cell runs as a script, the variables
shared down the notebook (and kept for the next runs of its cells).
Cells in different sessions share them too; but those run at the same
time, so a cell that needs a value another session is still working out
doesn't wait for it — run the setting cell first.

A line counts as a directive only when its first word is one (`set`,
`var`, `for`, `while`, `if`, `elif`, `else`, `match`, `case`, `default`,
`end`, `break`, `continue`, `print`, `pause`, `on`) or it assigns
(`-- @x = …`, `-- @x++`); `-- @author someone` stays a comment.

## 2. Values

| Kind | Written | Notes |
|---|---|---|
| number | `123`, `-4`, `1.5` | integers stay integers |
| string | `'eu'`, `"eu"` | both quotes are strings here (in SQL `"` is a name; inside a directive it isn't). `\'` / `''` inside; `&x`, `&x.field`, `&{…}` put in as text (see below) |
| template | `` `shard ${i}: ${n} rows` `` | `${…}` takes any expression; `&x` too |
| boolean | `true`, `false` | |
| null | `null` | |
| date | `202611 \| date yyyymm`, `'2026-11-01' \| date` | see §4; a date keeps the precision it was read with |
| list | `1, 2, 3` · `[1, 2, 3]` · `(1, 2, 3)` · `{1, 2, 3}` | all four the same; elements of any kind; `[]` is an empty one |
| dictionary | `{"key1": 1, "key2": 2}` · `{key1: 1}` | `{…}` with `:` inside is a dictionary; `{}` is an empty one |
| query | `(select …)` / `(with … select …)` | runs on the tab's connection, see below |

### `&` in strings

A directive's string takes variables with `&`, as SQL does (§5): `&x`,
`&x.field`, `&{expr}`, `&x.` (the dot ends the name). They're put in when
the directive is reached; a name with no value stays as written
(`'R&D'`, `'a & b'`), and `:` isn't touched.

```sql
-- @set i = 7
-- @set t = 'events_&i'                                  -- events_7
-- @set part = "&t._&{i + 1}"                            -- events_7_8
-- @set q = 'select count(*) from &t where d = :d'       -- select count(*) from events_7 where d = :d
-- @for k in 1..3
-- @print('part_&k')
-- @end for
```

A string that starts like SQL (`select`, `with`, `insert`, `update`,
`delete`, `merge`, `create`, `alter`, `drop`, `truncate`, `values`) is
coloured as SQL and has the editor's hints inside, as a `(select …)` query
has; its `&x` are coloured as variables.

### Values from a query

A query in parentheses runs when the directive is reached, in the same
session as the script (so it sees the script's uncommitted changes):

| The query returns | The value is |
|---|---|
| one row, one column | that value (`@set n = (select count() from t)`) |
| one column, any rows | a list of values |
| several columns | a list of rows; a row is a dictionary by column name (`t.name`, `t["name"]`) |
| no rows | `null` for the first case, an empty list otherwise |

Its text is kept too: `@set top = (select …)` then `@print(top | sql text)`
prints the SQL that ran (its `&x` put in), and `&{top | sql text}` puts it
into another query (`&{top | sql}` puts the rows read). Only for the query
alone after `=` (`(select …) | list` keeps the values only).

`| list` makes a one-row, one-column answer a list anyway.

Column types come through: numbers as numbers, dates as dates, the rest as
strings, NULL as `null`.

### A query of its own lines: `= query … @end query`

A long query goes under its directive as plain SQL, up to `@end query`
(a bare `@end` too). It's coloured, hinted, checked, laid out and folded
like any other SQL; its `&x` are put in when the block is reached (in a
loop: each pass's).

```sql
-- @var top = query
select customer_id, sum(total) s
  from orders_&m
 where d >= :start
 group by 1
 order by 2 desc
-- @end query
```

- One statement between the two lines (`;` after it may be left out);
  only SQL there, no directives.
- **Read when wanted.** The query isn't run at the block: its rows are
  read the first time they're wanted (`@for r in top`, `len(top)`,
  `top[0].s`, `@print(top)`, `&top`), in the script's session, then kept.
  The value is as for `(select …)` above.
- **Alone as a statement** — a line `&top` (`&top;`) — the query itself
  runs there, as if its text stood in its place; its rows aren't read
  first. Inside other SQL `&top` puts in what it read (a value, a list);
  rows of several columns don't go in as they are: `&{top | sql text}`
  puts its SQL, `&{top | sql}` its rows as a table, `&top.col` a value.
- **Pipes** go on the line: `-- @var ids = query | map it.id | unique`
  (they read the rows at once). `-- @var q = query as text` keeps the SQL
  as a string. `+=` works too: `-- @rows += query`.

### A query's SQL in another one: `| sql`

`x | sql` is SQL that gives what `x` holds, to put in with `&`:

```sql
with top as (&{top | sql})
select c.name, t.s from customers c join top t on t.customer_id = c.id;
```

| `x` | `&{x \| sql}` puts in |
|---|---|
| a query whose rows weren't read | its own text (it runs again where it's put: no rows go through the client) |
| a query whose rows were read (by a `@for` over it…) | those rows as a table: what the loop saw goes in |
| a list of rows, a list, a value | a table of them (`select 1 as id, 'a' as name union all select …`; Oracle `from dual`) |

`| sql text` always puts the query's text in (a one-line `(select …)` too), `| sql rows` always its rows
(read then if they weren't). Past 1000 rows as values a note in Output
says so: with no snapshot needed `| sql text` is lighter. An empty answer
is a table with its columns and no rows. Hints know the query's columns
through `&{x | sql}` before a run.

## 3. Variables

```sql
-- @set x = 123
-- @var x = 123          -- @var is the same as @set
-- @x = x - 1            -- assignment to an existing variable
-- @x += 2               -- also -=, *=, /=
-- @x++                  -- and @x--
-- @ls |= pop            -- ls = ls | pop (collections, §4)
-- @set r = 1..5         -- a range: the list [1, 2, 3, 4, 5]
```

Names are letters, digits and `_`, not starting with a digit, compared in
any case (`X` is `x`), as SQL names are.

Scope:

- A variable lives from where it's set to the end of the script; in a
  notebook, for the cells below too (in the order they run).
- A loop variable (`@for i in …`) lives inside its loop only.
- A variable used in SQL but never set is asked for before the run, in the
  same window that asks for `:name` / `&name` now (remembered values and
  all). A variable set by a directive is never asked.

### Elements and expressions

```
ls[0]          first element (negative counts from the end: ls[-1])
dk["key1"]     dk.key1          a dictionary's value
t.name         a row's column
len(ls)        a list's / dictionary's / string's length
upper(s) lower(s) keys(dk) values(dk)
```

Operators, loosest first:

```
or
and
not
=  ==  !=  <>  <  <=  >  >=  in  (x in ls, "key1" in dk)
+  -           (+ on strings joins them; a list + a list joins the lists)
*  /  %
-x             unary minus
|              pipe (conversion, a collection's operation), §4
a.b  a[i]  f(…)  (…)
```

Comparisons between a number and a string compare numbers when the string
reads as one; dates compare as dates.

## 4. Conversions: `|`

```
x | number                 '12' → 12
x | string                 12 → '12'
x | string mmyyyy          a date (or a date's text) → text by the mask: '112026'
x | date                   '2026-11-01' (ISO, with or without time) → a date
x | date yyyymm            202611 / '202611' read with the format → a date
x | list                   a single value → a list of one
d | range month            a date's period cut into months: a list of dates
```

The same pipe formats a value where it's used (§5): a date piped to
`date yyyymmdd` while it's already a date becomes text in that format —
or, saying so, `| string yyyymmdd` (`202611 | date yyyymm | string
mmyyyy` → `'112026'`).

Date format tokens (Oracle style, any case): `yyyy`, `yy`, `mm`, `dd`,
`hh24`, `hh`, `mi`, `ss`, `q` (quarter), `ddd` (day of year); anything else
is taken as it is. Unquoted, a format is its words glued by `-` `.` `/`
`:` `_` (`yyyy-mm-dd`, `dd.mm.yyyy`, `yyyymmdd_hh24`); with a space it's
quoted (`| date 'dd.mm.yyyy hh24:mi'`).

A date remembers its precision: `202611 | date yyyymm` is the month
2026-11; used without a format it prints as `2026-11-01`.

**Numbers aren't guessed to be dates**, but for a year: `2026` (four
digits) is the year 2026 wherever a date is wanted; `202611` or `20261105`
are numbers until read with a format (`| date yyyymm`), and saying
otherwise is an error that names the format to add. Text in the usual
form (`'2026'`, `'2026-11'`, `'2026-11-05'`, `'2026-11-05 10:30'`) is
read by itself.

### A period cut: `| range`

```
2026 | range month                        12 months of 2026
2026 | range day                          every day of the year
202611 | date yyyymm | range day          the days of November
20261105 | date yyyymmdd | range 6 hour   00:00, 06:00, 12:00, 18:00
'2026-11' | range week                    weeks from the 1st (the last one may start in it only)
[2025, 2026] | range quarter              a list: each item cut, all in one list
```

`range` takes `second`, `minute`, `hour`, `day`, `week`, `month`,
`quarter`, `year`, with a count before it if wanted. The items are dates
of the unit's precision, so each is a period of its own:

```
m.start  m.end             the period's first moment and the next one's (2026-11-01, 2026-12-01)
m.last                     its last second (2026-11-30 23:59:59), for BETWEEN
m.year  m.quarter  m.month  m.day  m.hour     its parts (month, day, hour with two digits)
```

`where dt >= :{m.start} and dt < :{m.end}` takes one month of rows with no
date arithmetic, fractions of a second in the last day too.
`between :{m.start} and :{m.last}` is the same for columns without
fractions (`23:59:59.5` falls past `.last`).

### Collections: `| push`, `| pop`, `| map`…

The same pipe changes a list (or a dictionary); each gives a new one, the
variable keeps its own until it's given back (`@ls = ls | pop`, or in
place: `@ls |= pop`).

```
ls | push x                x added at the end
ls | push x at 0           … at a place (0 the first, -1 the last)
ls | pop                   the last taken off
ls | pop 0                 the first (-2: the one before the last)
ls | remove x              all equal to x taken off
ls | map it * 2            each item (it) worked out
ls | map x => x * 2        the same, the item named
ls | filter it > 3         those that fit kept
ls | sort  /  sort desc    by the items
ls | sort by it.total desc by what each gives (rows of a query)
ls | reverse               in reverse
ls | unique                repeats taken off
ls | join  /  join '-'     the items as text, ", " or the given text between

d | push {k: 1}            keys added (or set)
d | pop 'k'  /  remove 'k' a key taken off (pop alone: the last)
d | filter it.value > 1    a dictionary's item is {key, value}
d | map it.key             … a list of what each gives
d | sort  /  sort by it.value
```

They chain: `rows | filter it.n > 0 | sort by it.n desc | map it.name`.
An operation's argument ends at the next `|`; a pipe inside it goes in
brackets: `ls | map (it | string) + '!'`. A range is a list too, and an
operation after it takes the whole list: `@for i in 01..16 | filter it % 2 = 0`
(`it` is the item while filtering; the loop's own name is set after),
`@set even = (1..10) | filter it % 2 == 0`.

## 5. Variables in SQL: `:` and `&`

As now: **`:` puts in a value, `&` puts in text as it is.**

| Value | `:x` | `&x` |
|---|---|---|
| number `7` | `7` | `7` |
| string `eu` | `'eu'` (quotes inside doubled) | `eu` |
| date | `'2026-11-01'`; Oracle: `DATE '2026-11-01'` (with time: `TIMESTAMP '…'`) | `2026-11-01` |
| list `1, 2, 3` | `1, 2, 3` — for `in (:ls)` | `1,2,3` |
| list `'a', 'b'` | `'a', 'b'` | `a,b` |
| `null` | `NULL` | empty |
| dictionary | an error (take a field) | an error |

```sql
from events_&i                     -- events_7
from events_&i._old                -- the dot ends the name: events_7_old
from &t.database..&t.name          -- a row's fields; the first dot after a name ends it, so `..` = one dot
where day = :d and region in (:regions)
from events_&{d | date yyyymmdd}   -- {…} takes an expression (a pipe, an element, arithmetic)
where n > :{limit * 2}
```

`::type` casts, `:=`, ClickHouse's `{p:Type}` and names with no value stay
as they are. `&` goes in strings and quoted names too, as SQL*Plus has it
(`like 'events_&i%'`), and right after a name (`events_&i`); `:` doesn't
go in strings. Neither goes in comments.

## 6. Loops

```sql
-- @for i in 0 .. 15               -- a range, both ends in
-- @for i in 0 .. 100 step 10
-- @for i in 15 .. 0               -- downwards (step -1 by itself)
-- @for i in 01 .. 16              -- leading zeros keep the width: 01, 02 … 16
-- @for c in 'a' .. 'f'            -- letters
-- @for d in 202611 .. 202612 | date yyyymm step day
-- @for d in '2026-11-01 00:00' .. '2026-11-01 23:00' | date step hour
-- @for x in [1, 2, 3]             -- a list (any of the four forms)
-- @for x in ls                    -- a list from a variable
-- @for t in (select database, name from system.tables where name like 'ev_%')
-- @for n, x in ls                 -- with the pass number (from 0)
-- @for k, v in dk                 -- a dictionary: key and value
-- @for m in 2026 | range month    -- the months of a year (§4)
-- @for m as yyyymm in 2026 | range month     -- each one as text: '202601' … '202612'
-- @for d as date yyyymm in 202601 .. 202612  -- numbers read as dates
…
-- @end for
```

- **`as`** converts each item as it's given to the loop's variable: a bare
  mask is `| string mask` (`as yyyymm`, `as 'dd.mm.yyyy'`), or any
  conversion of §4 (`as date yyyymm`, `as number`, `as string`). With two
  names (`k, v`) it's the value's.

- **Date ranges.** `step` takes `minute`, `hour`, `day`, `week`, `month`,
  `quarter`, `year`, with a count before it if wanted (`step 2 hour`). A
  pipe after a range reads both ends (`202611 .. 202612 | date yyyymm`); the
  long form, each end piped, works too. **The end is in up to the end of
  its precision**: `202611 .. 202612 | date yyyymm step day` is every day of
  November and December. Without `step`, a date range steps by its
  precision (months here).
- **The list is worked out once**, when the loop starts; changing the
  variable inside doesn't change the passes.
- `@break` leaves the loop, `@continue` goes to the next pass.

### While

```sql
-- @while x < 10
-- @x++
-- @end while

-- @while (select count() from system.mutations where not is_done) > 0
-- @pause 10s
-- @end while
```

The condition is checked before every pass. A query in it runs each time.

`@end` alone closes whichever block is open; `@end for` / `@end while` /
`@end if` / `@end match` are checked against what they close.

**Runaway guard**: Stop ends any loop at once (the running statement is
cancelled too). A loop that makes 100 000 passes without running any SQL
stops with an error, as it surely spins.

## 7. Conditions

```sql
-- @if n = 0
-- @print('nothing to do')
-- @elif n < 1000
insert into small select * from src;
-- @else
insert into big select * from src;
-- @end if

-- @match region                  -- the first case that fits; none fits: @default
-- @case 'eu', 'uk'               -- any of these values
optimize table events_eu final;
-- @case 1 .. 5                   -- a range (dates too)
-- @case [6, 7, 8]                -- in a list
-- @default
-- @print('unknown region ', region)
-- @end match
```

`@else if` is the same as `@elif`. A condition is true when it's `true`, a
non-zero number, a non-empty string / list / dictionary; `null` is false.

## 8. Output and the rest

```sql
-- @print('shard ', i, ': done')            -- the arguments joined
-- @print(`shard ${i}: ${n} rows`)
-- @print(t.name, ' → ', d | date yyyymmdd)
-- @print(ls)                                -- [1, 2, 3]; dictionaries {"key1": 1}
-- @pause 10s                                -- also 500ms, 2m
-- @on error continue                        -- or stop (the default)
```

- `@print` writes to Output (where DBMS_OUTPUT and RAISE NOTICE go).
- `@on error continue`: a statement failing in a loop is logged and the loop
  goes on with the next pass; `stop` ends the run there. It holds from where
  it's written to the end of the script (or the next `@on error`).

### Functions: `@fun`

A function of the script's own, made of directives:

```sql
-- @fun part(t, n = 1)                 -- parameters; a default from the first one with it on
--   @if n < 10
--     @return t + '_0' + n
--   @end if
--   @return t + '_' + n                -- @ret is the same; a bare @return gives null
-- @end fun                             -- @end function, a bare @end too

-- @print(part('calls', 7))             -- calls_07
-- @print(part('calls'))                -- calls_01: n's default
-- @for i in 1..3
select count(*) from &{part('events', i)};
-- @end for
```

- **In a pipe.** `x | f` is `f(x)`, `x | f(b)` is `f(x, b)`: any name
  after `|` that isn't a pipe of its own is a function (`ls | map
  twice(it)`, `@s |= tidy`).
- **Directives only.** Its body holds directives: `@set`, `@if`, `@for`,
  `@print`… and queries as values (`(select …)`, `= query … @end query`);
  a SQL statement in it is a mistake shown before the run.
- **Its variables.** Its parameters and what it sets are its own and gone
  after the call; the script's variables are seen as they are at the call
  (setting one inside sets the function's own copy).
- **Where.** On the top level only (not inside a loop or another `@fun`),
  one per name; known from the run's start, so called above where it
  stands. A notebook's cells share their functions as they share
  variables.
- **Names.** Not a built-in function's (`len`, `upper`…), a pipe's (`map`,
  `join`, `add`…) or a directive's word.
- **Calling itself** goes up to 100 calls deep; past that it's taken for
  endless and stopped.
- A mistake inside says where: `part(), line 4: "x" has no value`, at the
  calling line.

## 9. Running it

- **Read through first.** The whole script's directives are parsed before
  anything runs; a mistake (an unclosed loop, `@end while` closing a `@for`,
  an unknown name in an expression) is shown with its line and nothing runs.
- **(Not yet.) Before a run with loops**, the run bar says how much is ahead when it
  can be known without the server: "16 passes × 2 statements". **Dry run**
  ("Show SQL") expands the script with the values it would get and opens
  the result in a new tab without running anything; queries in directives
  are run for it (read only), or left as `(query)` when the dry run is told
  not to touch the server.
- **While it runs**: progress "7/16 · i = 06" by the results' tabs; each
  pass's statements log as usual (time, rows); results of the last pass's
  SELECTs are shown (each pass's result takes the place of the one before,
  to keep memory flat; `@print` is the way to keep a figure from each
  pass).
- **The session**: everything runs in the connection's session, one
  statement after another, like a script now — transactions and auto-commit
  as set; the "uncommitted changes" prompts work as before.
- **Stop** cancels the statement running and ends the run; a statement
  queued behind it doesn't start.

## 10. Grammar

```
directive  = "@" ( set | assign | for | while | if | elif | "else" | match
                 | case | "default" | end | "break" | "continue"
                 | print | pause | onerror | fun | return ) [ "--" comment ]
if         = "if" expr
elif       = ("elif" | "else" "if") expr
match      = "match" expr
case       = "case" ( range | expr { "," expr } )
set        = ("set" | "var") name "=" ( expr | query )
query      = "query" ( { "|" conv } | "as" "text" )   (then SQL lines, then "@end" [ "query" ])
assign     = name ( ("=" | "+=") query | ("=" | "+=" | "-=" | "*=" | "/=") expr | "|=" conv { "|" conv } | "++" | "--" )
for        = "for" name [ "," name ] [ "as" ( format | conv ) ] "in" source
source     = range | expr
range      = expr ".." expr [ pipe ] [ "step" [ number ] [ unit ] ]
unit       = "second" | "minute" | "hour" | "day" | "week" | "month" | "quarter" | "year"
while      = "while" expr
end        = "end" [ "for" | "while" | "if" | "match" | "query" | "fun" ]
print      = "print" "(" [ expr { "," expr } ] ")"
pause      = "pause" duration                 (10s, 500ms, 2m)
onerror    = "on" "error" ( "stop" | "continue" )
fun        = ("fun" | "function") name [ "(" [ param { "," param } ] ")" ]   (then directives, then "@end" [ "fun" ])
param      = name [ "=" expr ]
return     = ("return" | "ret") [ expr ]

expr       = or
or         = and { "or" and }
and        = not { "and" not }
not        = [ "not" ] cmp
cmp        = add [ ( "=" | "==" | "!=" | "<>" | "<" | "<=" | ">" | ">=" | "in" ) add ]
add        = mul { ( "+" | "-" ) mul }
mul        = unary { ( "*" | "/" | "%" ) unary }
unary      = [ "-" ] piped
piped      = post { "|" conv }
conv       = "number" | "string" [ format ] | "list" | "date" [ format ]
           | "push" arg [ "at" arg ] | "pop" [ arg ] | "remove" arg
           | "map" fn | "filter" fn | "sort" [ "by" fn ] [ "desc" | "asc" ]
           | "reverse" | "unique" | "join" [ arg ] | "range" [ number ] unit
           | "sql" [ "text" | "rows" ]
           | name [ "(" args ")" ]              (a @fun, the value first)
arg        = expr                              (a "|" ends it, unless in brackets)
fn         = [ name "=>" ] arg                 (without a name: "it")
post       = atom { "." name | "[" expr "]" | "(" args ")" }
atom       = number | string | template | "true" | "false" | "null"
           | name | list | dict | "(" query ")" | "(" expr ")" | "(" expr "," … ")"
list       = expr "," expr { "," expr }        (bare, in a @set / @for only)
           | "[" … "]" | "{" … "}" | "(" … ")"
dict       = "{" key ":" expr { "," key ":" expr } "}"
```

In SQL text:

```
:name  :name.field  :{expr}       a value
&name  &name.field  &{expr}       text as it is
&name.                            the dot ends the name
```

## 11. Open questions

- Results of every pass gathered into one table (a UNION of the passes'
  SELECTs) — useful for "count per shard"; `@print` covers it for now.
- Running passes in parallel (several sessions) — ClickHouse would like it;
  later, with a limit on sessions.
- The value of `&i` on hover during a run.

## 12. In the editor

- **`@` on an empty line** of a script that has directives becomes `-- @`
  (the `-- ` is hidden off the caret's line, so it's easily left out). A
  line `@return x` left without `--` is a mistake shown before the run: it
  would go to the database as SQL.

- **Colours**: the `--` before a directive faint, its words by kind —
  loops (`@for`, `@while`, `@break`, `@continue`), conditions (`@if`,
  `@elif`, `@else`, `@match`, `@case`, `@default`), variables (`@set`,
  `x = …`), the rest (`@print`, `@pause`, `@on error`); functions
  (`@fun`, `@return`, the calls) in the functions' colour; a bare `@end` in
  its block's colour. Variables as parameters, strings, numbers and a
  query's SQL as usual; `&x`, `&{…}`, `:{…}` in the SQL as parameters (in
  strings too). Each colour is set in Settings → Colours.
- **`-- ` hidden**: off the caret's line a directive shows as `@for i in
  1..3`, the `-- ` before it laid out with no width; on the caret's line
  it's there to edit. The text itself keeps it (copied, saved, run as a
  comment). Settings → Colours has a box to show it always.
- **Rainbow bands and frames**: a block (`@for` … `@end for`) is a
  construct like BEGIN … END: a band under the indent of what's inside, a
  frame round it, folded by its first line.
- **Indents**: Enter after a line that opens a block (or `@else`,
  `@case`) goes a level in. The formatter lays what's inside a block a
  level right of its directive, `@else` / `@case` / `@end` at the block's
  own; `&x`, `&{…}`, `:{…}` are kept as written (`events_&i` isn't split).
- **Hints**: after `-- @` the directives (`for`, `if`, `match` as blocks
  with their `@end`; the open block's `@end …` first); further on the
  script's variables, `len()` / `upper()` / …, `step` and the date units,
  the conversions after `|`, `error continue | stop` after `@on`; inside a
  directive's `(select …)` the usual SQL hints (tables, columns, aliases);
  in the SQL the variables after `&` and `:`.
- **Help**: Ctrl+click on a directive's word shows what it does, with an
  example.
- The checker doesn't call a name made with `&x` (`events_&i`) unknown.
- **Names made with `&x`**: hints, the ghost hint, Ctrl+click and `*`
  read the name as it comes out — `-- @var m = 202606 | date yyyymm |
  string mmyyyy` then `from bis.calls_&m c`: `c.` hints the columns of
  `bis.calls_062026`. The variables are worked out from the directives
  above without running anything: plain values, conversions, ranges and
  collections; a loop's variable takes its first pass. A query's value
  can't be known before a run, so such names stay unhinted.

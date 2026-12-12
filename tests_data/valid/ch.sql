create table db.t on cluster c (id UInt64, d Date) engine = MergeTree order by id
create table db.t on cluster '{cluster}' (id UInt64) engine = ReplicatedMergeTree('/a/{shard}', '{replica}') partition by toYYYYMM(d) primary key id order by (id, d) sample by id ttl d + interval 1 month delete settings index_granularity = 8192
create table db.t on cluster c as db.s engine = Distributed(c, db, s, rand())
create table t on cluster c engine = MergeTree order by tuple() as select 1 as a
create or replace table t on cluster c (a Int32 default 1, b String materialized toString(a), c Int8 alias a + 1, e String codec(ZSTD(1)), index i a type minmax granularity 4, projection p (select a order by b), constraint cc check a > 0) engine = MergeTree order by a
create materialized view v on cluster c to db.t as select a, count() as n from s group by a
create materialized view v refresh every 1 hour engine = MergeTree order by a as select a from s
create view v on cluster c as select * from t
create dictionary d on cluster c (id UInt64, n String default '') primary key id source(clickhouse(table 't' db 'x')) layout(flat()) lifetime(min 1 max 10)
create database d on cluster c engine = Atomic
create user u on cluster c identified with plaintext_password by 'x' default role r
grant on cluster c select, insert on db.* to u with grant option
revoke on cluster c select on db.t from u
alter table t on cluster c add column x Int32 after a, drop column y, modify column z String default ''
alter table t on cluster c delete where a = 1
alter table t on cluster c update a = 1, b = 'x' where c = 2
alter table t on cluster c drop partition '2020-01-01'
alter table t on cluster c attach partition 202001 from s
alter table t on cluster c modify ttl d + interval 1 day
alter table t on cluster c modify setting a = 1
alter table t on cluster c modify order by (a, b)
alter table t on cluster c modify query select a from s
alter table t on cluster c add index i a type bloom_filter(0.01) granularity 1 first
alter table t on cluster c freeze partition 1 with name 'x'
alter table t on cluster c move partition 1 to table s
alter table t on cluster c materialize projection p in partition 1
drop table if exists t on cluster c sync
drop view if exists v on cluster c no delay
drop dictionary d on cluster c
truncate table if exists t on cluster c
rename table a to b, c to d on cluster c
exchange tables a and b on cluster c
detach table t on cluster c permanently
attach table t on cluster c
optimize table t on cluster c partition 1 final deduplicate by a
delete from t on cluster c where a = 1
system flush logs on cluster c
system reload dictionary on cluster c d
system sync replica on cluster c db.t
system drop mark cache
system stop merges on cluster c t
kill query on cluster c where user = 'x' sync
kill mutation where database = 'd' and table = 't'
select * from t final where a = 1
select * from t as x final prewhere a = 1 where b = 2
select * from t sample 0.1 offset 0.5
select a, b from t array join b as c, d
select a from t left array join b where c = 1
select a from t array join arr as x where x = 1 group by a
select a from t global any left join s using a
select a from t global any left join s using (a, b) where a in (select b from z)
select a from t any inner join s on t.a = s.a
select a from t left any join s on t.a = s.a
select a from t asof left join s on t.a = s.a and t.d >= s.d
select a from t left semi join s using a where a > 1
select a from t left anti join s using a
select a from t paste join s
select a from t cross join s where t.a = s.a
select a, count() from t group by a with totals
select a, count() from t group by a with rollup with totals having count() > 1 order by a
select a, count() from t group by rollup(a)
select a, count() from t group by grouping sets ((a), ())
select a, count() from t group by all order by all
select a from t order by a with fill from 1 to 10 step 1 interpolate (b as b + 1)
select a from t order by a limit 1 by a limit 10
select a from t order by a limit 1, 2 by a, b
select a from t order by a limit 10 with ties
select a from t limit 5 offset 1
select a from t settings max_threads = 1 format JSONEachRow
select a from t format TabSeparated settings max_threads = 1
select a from t into outfile 'x.csv' format CSV
select a from t where a > 1 settings max_threads = 1, join_use_nulls = 1
select * except (a, b) replace (c + 1 as c) from t
select * except a from t
select columns('a.*') apply(sum) from t
select a.1, b.2 from t
select arrayMap(x -> x + 1, a), arrayFilter((x, y) -> x > y, a, b) from t
select [1, 2, 3][1], map('a', 1)['a'], (1, 2).1
select a ? b : c from t
select sumIf(a, b = 1), quantile(0.5)(a), countIf(a > 1) from t
select a, sum(b) over w from t window w as (partition by a order by b rows between unbounded preceding and current row)
select a from t qualify row_number() over (partition by a order by b) = 1
with 1 as x, (select max(a) from t) as m select x, m from t
with x as (select 1 as a) select * from x
with recursive r as (select 1 as n union all select n + 1 from r where n < 5) select * from r
select a from t union all select b from s
select a from t union distinct select b from s
select a from t except select b from s
select a from t intersect select b from s
select * from numbers(10)
select * from remote('h:9000', db.t) where a = 1
select * from cluster('c', db.t)
select * from url('http://x', CSV, 'a Int32') settings max_threads = 1
select * from (select 1 as a) as s inner join (select 1 as a) as z on s.a = z.a
from t select a where a = 1
from t select a, count() group by a
select {p:UInt32} from {t:Identifier}
select interval 1 day + d, d - interval '1' month from t
select date '2020-01-01', timestamp '2020-01-01 00:00:00'
select case when a then 1 else 2 end, if(a, 1, 2), multiIf(a, 1, b, 2, 3) from t
select cast(a as Nullable(String)), a::UInt8 from t
select a like '%x', a ilike 'x', a not in (1, 2), a global in (select 1), a is null from t
select extract(year from d), substring(a from 1 for 2), trim(both ' ' from a) from t
select distinct on (a) a, b from t
select distinct a from t
select top 5 a from t
insert into t values (1, 2), (3, 4)
insert into t (a, b) format JSONEachRow
insert into t (* except (a)) values (1)
insert into t settings async_insert = 1 values (1)
insert into t select a from s settings max_threads = 1
insert into function remote('h', db.t) select 1
insert into t from infile 'a.csv' format CSV
explain pipeline select a from t
explain indexes = 1 select a from t
explain syntax select a from t
describe table t
describe (select 1)
show create table t
show tables from db like 'x%'
show processlist
exists table t
use db
set max_threads = 1
check table t
select a from t where (a, b) in ((1, 2), (3, 4))
select sum(a) filter (where b > 1) from t
select a from merge('db', '^t') where _table = 'x'
select a from t prewhere a > 1 order by a
select argMax(a, b) as x from t group by c having x > 1
select a, b from t where a = 1 order by a asc nulls last collate 'ru'
select a from t where match(a, 'x') and has(b, 1)
select a from t join s on t.a = s.a join z on z.a = s.a
select a from t, s where t.a = s.a
create function f on cluster c as (x, y) -> x + y
create table t (a Int32) engine = Kafka settings kafka_broker_list = 'x', kafka_topic_list = 'y'
create table t (a Int32) engine = Memory comment 'x'
create temporary table t (a Int32)
create table t clone as s
create row policy p on cluster c on db.t for select using a = 1 to u
create quota q on cluster c for interval 1 day max queries = 10 to u
create settings profile p on cluster c settings max_threads = 1 to u
create role r on cluster c
drop user u on cluster c
set role default
undrop table t on cluster c
backup table t on cluster c to Disk('x', 'y')
restore table t on cluster c from Disk('x', 'y')
select a from t any left join s on t.a = s.a array join b
select number % 2 = 0 as even, -number from numbers(3)
select a from t where a between 1 and 2 and b not like 'x'
select count(distinct a), uniqExact(a) from t
select grouping(a) from t group by cube(a)
select t.* from t
select t.* except (a) from t
select a from t where not a and (b or not c)
select a from db.t as t semi left join db.s as s using (a)
select a from t global left join s on t.a = s.a
select a from t left outer join s on t.a = s.a full outer join z on z.a = t.a
select a from t where a = any(select 1)
select a from t where a >= all (select 1)
alter user u on cluster c identified by 'x'
alter table t on cluster c comment column a 'x'
alter table t on cluster c rename column a to b
alter table t on cluster c clear column a in partition 1
alter table t on cluster c replace partition 1 from s
alter table t on cluster c modify comment 'x'
alter table t on cluster c reset setting a
create table t on cluster c (a Int32, primary key (a)) engine = MergeTree
create table t uuid '00000000-0000-0000-0000-000000000001' on cluster c (a Int32) engine = Memory
create named collection n on cluster c as a = 1, b = 'x'
system start ttl merges on cluster c db.t
system restart replica on cluster c db.t
DROP TABLE IF EXISTS a.b ON CLUSTER 'bigdata_cluster'
select a from t, s array join t.b as c, d where t.a = s.a
select a from t where left(a, 3) = 'x' and format('{}', a) = left(b, 3) or right(a, 1) > 'y'

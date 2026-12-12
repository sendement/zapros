create global temporary table t (a number) on commit preserve rows
create private temporary table t (a number) on commit drop definition
create table t (a number references s (a) on delete set null, b number generated always as (a * 2) virtual) tablespace x pctfree 10
create table t (a date) partition by range (a) interval (numtoyminterval(1, 'MONTH')) (partition p values less than (date '2020-01-01'))
create table t (a number) partition by list (a) (partition p values (1, 2), partition d values (default))
create table t organization index as select 1 a from dual
create table t parallel 4 nologging as select * from s
create unique index i on t (upper(a), b desc) local online compress 1
create bitmap index i on t (s.a) from t, s where t.a = s.a
create materialized view v build immediate refresh fast on commit as select a from t
create materialized view v refresh complete on demand start with sysdate next sysdate + 1 as select a from t
create materialized view log on t with rowid, sequence (a) including new values
create synonym a for b.c
create sequence s start with 1 increment by 1 nocache
create public database link l connect to u identified by p using 'x'
create or replace view v as select a from t with read only
create or replace force view v (a, b) as select 1, 2 from dual
create context c using p
select a from t where rownum < 5
select a from t@link where a = 1
select a from s.t@l.x x
select level, a from t start with a = 1 connect by nocycle prior a = b and level < 5 order siblings by a
select sys_connect_by_path(a, '/') from t connect by prior a = b start with b is null
select a from t as of timestamp systimestamp - interval '1' hour
select a from t as of scn 1 where a = 1
select versions_starttime from t versions between scn minvalue and maxvalue
select a from t partition (p) x where a = 1
select a from t partition for (1)
select a from t subpartition (p)
select a from t sample (10) seed (1)
select a from t, s where t.a = s.a(+)
select * from t pivot (sum(a) for b in (1 as x, 2 as y))
select * from t unpivot include nulls (a for b in (c, d))
select * from t model partition by (a) dimension by (b) measures (c) rules (c[1] = 2)
select * from t match_recognize (partition by a order by b measures a as x pattern (z+) define z as a > 1)
select a from t cross apply (select 1 from dual) x
select a from t outer apply (select 1 from dual) x
select * from table(f(1))
select * from table(p.f(1)) x
select column_value from xmltable('1 to 3')
select * from json_table('[]', '$[*]' columns (a number path '$.a' null on error))
select listagg(a, ',' on overflow truncate) within group (order by b) over (partition by c) from t
select max(a) keep (dense_rank last order by b) over (partition by c) from t
select a from t for update of a nowait
select a from t for update wait 5
select a from t offset 5 rows fetch next 10 percent rows with ties
select a from t order by a nulls first fetch first row only
with f as (select /*+ materialize */ 1 a from dual) select * from f
with r (n) as (select 1 from dual union all select n + 1 from r where n < 5) cycle n set c to 1 default 0 select * from r
select a from t minus select a from s
select unique a from t
select q'[it's]', n'x', date '2020-01-01', interval '1' day from dual
select a from t where a is not null and regexp_like(a, 'x')
select cast(a as varchar2(10 char)), extract(year from a), trim(both 'x' from a) from t
select cursor(select 1 from dual) from t
select a from containers(t)
select json_value(a, '$.x' returning number error on error null on empty) from t
insert all into t (a) values (1) into s (a) values (2) select 1 from dual
insert all when a > 1 then into t (a) values (a) else into s (a) values (a) select a from z
insert first when a > 1 then into t values (a) select a from z
insert /*+ append */ into t select a from s
insert into t (a) values (1) returning a into :x
insert into t (a) values (s.nextval) log errors into e ('x') reject limit unlimited
insert into (select a from t) values (1)
update t set (a, b) = (select 1, 2 from dual) where a = 1
update (select a from t) set a = 1 where a = 2
update t partition (p) set a = 1 where a = 2
delete t where a = 1
delete from t partition (p) where a = 1
merge into t using (select 1 a from dual) s on (t.a = s.a) when matched then update set t.b = 1 where t.c = 1 delete where t.d = 1 when not matched then insert (a) values (s.a) where s.a > 1
alter table t add (a number default 1 not null, b date)
alter table t modify (a not null)
alter table t add constraint c foreign key (a) references s (a) on delete cascade enable novalidate
alter table t split partition p at (1) into (partition a, partition b)
alter table t exchange partition p with table s including indexes
alter table t truncate partition p update global indexes
alter table t move tablespace x online
alter table t drop column a cascade constraints
alter index i rebuild online
alter session set nls_date_format = 'x'
alter session set current_schema = x
alter system kill session '1,2' immediate
grant select, insert on t to u with grant option
grant read on directory d to u
grant create session to u
revoke all on t from u cascade constraints
comment on column t.a is 'x'
explain plan set statement_id = 'x' into p for select 1 from dual
audit select on t by access
lock table t in exclusive mode nowait
truncate table t drop storage
drop table t cascade constraints purge
flashback table t to before drop
purge recyclebin
analyze table t compute statistics
call p(1)
set transaction read only
savepoint a
rollback to a
create directory d as '/x'
create profile p limit sessions_per_user 1
create user u identified by x default tablespace y quota unlimited on y
select a from t where exists (select null from s where s.a = t.a)
select count(*) over () from t
select a from t natural join s
select a from t left join s partition by (s.b) on t.a = s.a

insert into t (a) values (1) on conflict (a) do update set a = excluded.a where t.a > 1 returning *
insert into t select a from s where true on conflict do nothing
insert or replace into t (a) values (1)
insert or ignore into t default values
replace into t values (1)
update or ignore t set a = 1 where b = 2
update t set a = 1 from s where s.a = t.a
update t set a = 1 where b = 2 order by c limit 1
create table t (a integer primary key autoincrement on conflict replace, b text not null on conflict ignore default 'x', unique (a, b) on conflict fail) without rowid, strict
create table t (a int references s (a) on delete cascade on update set null deferrable initially deferred)
create virtual table t using fts5 (a, b, content = '')
create index if not exists i on t (a collate nocase desc) where b is not null
create trigger tr after update of a on t for each row when new.a > 1 begin update t set b = 1 where a = new.a; end
create trigger tr instead of insert on v begin select raise(abort, 'x'); end
create temp view v as select 1
select a from t indexed by i where a = 1
select a from t not indexed
select a from t inner join s where t.a = s.a
select a from t where a glob 'x*' and b match 'y' and c is not d
select a from t limit 5 offset 1
select a from t limit 1, 2
select group_concat(a, ',' order by b) filter (where c) from t
select a from json_each('[]') where a = 1
select a from pragma_table_info('t')
select x'00', :a, @b, $c, ?1 from t
select cast(a as text), a ->> '$.x' from t
select a from t group by 1 having count(*) > 1
select max(a) from t having max(a) > 1
with recursive r(n) as (values (1) union all select n + 1 from r where n < 5) select * from r
with a as not materialized (select 1) select * from a
values (1, 2), (3, 4)
pragma foreign_keys = on
pragma table_info(t)
attach database 'x' as y
detach y
vacuum into 'x'
analyze t
reindex t
explain query plan select 1
begin immediate
savepoint a
release a
alter table t rename column a to b
alter table t add column a int default 1
drop table if exists t
delete from t where a = 1 returning *
select a from t natural join s
select sum(a) over (order by b groups between 1 preceding and 1 following exclude current row) from t
select a from t full outer join s on t.a = s.a
select iif(a, 1, 2), a is distinct from b from t

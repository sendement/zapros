insert into t (a) values (1) on duplicate key update a = values(a), b = b + 1
insert into t (a) values (1) as n on duplicate key update a = n.a
insert into t select a from s on duplicate key update a = s.a
insert into t select a from s where a > 1 on duplicate key update a = s.a
insert ignore into t set a = 1, b = 2
insert into t set a = 1 on duplicate key update a = 2
replace into t (a) values (1)
replace into t select a from s
create table t (a int auto_increment primary key, b timestamp default current_timestamp on update current_timestamp, key i (b), fulltext key f (c)) engine = InnoDB auto_increment = 5 default charset = utf8mb4 collate = utf8mb4_bin comment = 'x'
create table t (a int, constraint c foreign key (a) references s (a) on delete cascade on update set null)
create table t (a int) partition by range (a) (partition p values less than (1), partition m values less than maxvalue)
create table t like s
create table t select 1 as a
create fulltext index i on t (a)
alter table t add column a int after b, modify b int first, change c d int, add index i (a), drop index j
alter table t convert to character set utf8mb4
alter table t add constraint c foreign key (a) references s (a) on delete no action on update cascade
update t, s set t.a = s.a where t.b = s.b
update t join s on t.a = s.a set t.b = 1 where s.c = 1
update t set a = 1 order by b limit 1
delete t from t join s on t.a = s.a where s.b = 1
delete from t using t inner join s on t.a = s.a where s.b = 1
delete from t where a = 1 order by b limit 1
select a from t use index (i) where a = 1
select a from t force index for join (i) join s on t.a = s.a
select sql_calc_found_rows a from t limit 1, 2
select high_priority straight_join a from t
select a from t straight_join s on t.a = s.a
select a from t join s where t.a = s.a
select a from t limit 5 offset 1
select a from t group by a with rollup having a > 1
select a into @x from t
select a from t into outfile 'x' fields terminated by ','
select a from t for update skip locked
select a from t lock in share mode
select a from t partition (p) where a = 1
select a div 2, a mod 2, a <=> b, a xor b, a regexp 'x', a rlike 'x', binary a, !a from t
select group_concat(distinct a order by b separator ',') from t
select a->'$.x', a->>'$.y' from t
select if(a, 1, 2), ifnull(a, 1), interval 1 day + a, date_add(a, interval 1 day) from t
select match(a) against ('x' in boolean mode) from t
select convert(a using utf8mb4), cast(a as unsigned), char(1 using utf8), a collate utf8mb4_bin, _utf8'x' from t
select substring(a from 1 for 2), trim(leading 'x' from a), extract(day from a) from t
select * from json_table('[]', '$[*]' columns (a int path '$.a' default '1' on empty null on error)) j
select a from t natural left join s
select a from t left join (s, z) on s.a = t.a and z.a = t.a
select distinct a from t
select a from t having a > 1
select row_number() over w from t window w as (order by a)
with recursive r as (select 1 as n union all select n + 1 from r where n < 5) select * from r
load data local infile 'x' into table t fields terminated by ',' lines terminated by '\n' ignore 1 lines (a, b) set c = 1
show tables from d like 'x'
show full columns from t from d
show create table t
show index from t
show variables where variable_name = 'x'
set @a := 1, @b = 2
set names utf8mb4
set global x = 1
set session transaction isolation level read committed
start transaction with consistent snapshot
lock tables t read, s write
grant select on d.* to 'u'@'%' with grant option
revoke all privileges on d.* from 'u'@'%'
create user 'u'@'%' identified with mysql_native_password by 'x' require ssl
create event e on schedule every 1 day starts current_timestamp on completion preserve do delete from t where a = 1
create event e on schedule at current_timestamp + interval 1 hour do update t set a = 1 where b = 1
create trigger tr before insert on t for each row set new.a = 1
create definer = u@h sql security definer view v as select 1
explain format = json select 1
explain analyze select 1
analyze table t
optimize table t
call p(1, @x)
do sleep(1)
handler t open
table t order by a limit 1
values row(1, 2), row(3, 4)
rename table a to b, c to d
truncate t
use d
flush privileges
kill query 1
prepare s from 'select 1'
execute s using @a
select a from t where a in (select a from s) and not exists (select 1 from s)
select a from t where a member of ('[1]')
select a from t1 cross join t2 on t1.a = t2.a
select a from t join lateral (select 1) x

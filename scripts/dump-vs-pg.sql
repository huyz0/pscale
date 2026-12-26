-- What scripts/dump-vs-pg.sh dumps: of every kind of object that the server has.
create sequence own start 5 increment 2;
create table parent (id int primary key, name varchar(20) not null default 'x', price numeric(10,2), at timestamptz default now(), tags text[], doc jsonb, constraint pos check (price > 0));
create table child (a int, b text, c bigint generated always as identity, d int default nextval('own'), s serial, primary key (a, b), constraint uc unique (c));
create index on parent (name); create unique index pu on parent (price, id);
insert into parent values (1, E'a\tb\\', 1.5, '2024-01-02 03:04:05+00', '{a,"b c"}', '{"k": [1, null]}'), (2, 'q''é', null, null, null, null);
insert into child (a, b) values (1, 'x'), (2, 'y');
select setval('own', 20);
comment on table parent is 'it''s the parent'; comment on column parent.tags is E'two\nlines'; comment on column child.b is 'text';
comment on constraint pos on parent is 'a check'; comment on constraint uc on child is 'a key'; comment on index pu is 'an index'; comment on sequence own is 'numbers';
create schema "Other" create table child (id int primary key, p int references public.parent) create index by_p on child (p) create sequence own;
insert into "Other".child values (1, 2), (2, null); alter table child add column o int references "Other".child default nextval('"Other".own');
create schema empty authorization pg_monitor; comment on schema "Other" is 'another'; create schema moved create table t (id serial); alter schema moved rename to renamed; alter table renamed.t set schema empty;
create view "Other".a_view as select c.id, p.name from "Other".child c join parent p on p.id = c.p; create view first_by_name as select id from "Other".a_view; create view grouped as select p.*, count(*) from parent p join child on a = id group by p.id;
comment on view first_by_name is 'a view'; alter view grouped alter column count set default 3;

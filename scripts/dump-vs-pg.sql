-- What scripts/dump-vs-pg.sh dumps: of every kind of object that the server has.
create sequence own start 5 increment 2;
create table parent (id int primary key, name varchar(20) not null default 'x', price numeric(10,2), at timestamptz default now(), tags text[], doc jsonb, constraint pos check (price > 0));
create table child (a int, b text, c bigint generated always as identity, d int default nextval('own'), s serial, primary key (a, b), constraint uc unique (c));
create index on parent (name); create unique index pu on parent (price, id);
insert into parent values (1, E'a\tb\\', 1.5, '2024-01-02 03:04:05+00', '{a,"b c"}', '{"k": [1, null]}'), (2, 'q''é', null, null, null, null);
insert into child (a, b) values (1, 'x'), (2, 'y');
select setval('own', 20);

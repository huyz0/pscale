-- What a first session does: tables, rows, joins, aggregates, changes, blocks and errors.
create table customers (id int primary key, name text not null, city varchar(20));
create table orders (
    id bigint primary key,
    customer int not null,
    placed date,
    total numeric(10, 2),
    paid boolean default false
);
create unique index customers_name on customers (name);
create index orders_customer on orders (customer);
insert into customers values
    (1, 'Ada', 'London'), (2, 'Bo', 'Oslo'), (3, 'Cy', null), (4, 'Dee', 'Oslo');
insert into orders (id, customer, placed, total)
    select n, 1 + n % 3, d, n * 1.25
    from (values (1::bigint, date '2024-01-02'), (2, '2024-01-03'), (3, '2024-01-04'),
        (4, '2024-01-05'), (5, '2024-01-06'), (6, '2024-01-07'), (7, null)) as v(n, d);
select * from customers order by id;
select c.name, count(*), sum(o.total), min(o.placed), avg(o.total)
    from customers c join orders o on o.customer = c.id
    group by c.name order by c.name;
select c.name, o.id from customers c left join orders o on o.customer = c.id and o.total > 6
    order by c.name, o.id;
select city, count(*) from customers group by city having count(*) > 1;
\x
select * from orders where id = 3;
\x
update orders set paid = true, total = total + 1 where customer = 2 returning id, total, paid;
delete from orders where placed < '2024-01-03' returning *;
begin;
insert into customers values (5, 'Eve', 'Rome');
savepoint s;
insert into customers values (6, 'Ada', 'Rome');
rollback to s;
select count(*) from customers;
commit;
begin;
delete from customers;
select count(*) from customers;
rollback;
select count(*) from customers;
insert into customers (id) values (9);
select name from customers where nme = 'Ada';
select 1 / (id - id) from customers;
begin; select nonsense; select 1; commit;
\set who 'Bo'
select id from customers where name = :'who';
\pset null '(none)'
select id, city from customers where city is null;
\pset format unaligned
select id, name from customers order by id desc limit 2 offset 1;
\pset format aligned
select 'done' as state \gset
\echo :state
select id from orders order by id;
select id form orders;
drop table orders;
select * from orders;
drop table customers, orders;
drop table if exists orders;
drop table customers;

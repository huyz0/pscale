"""SQLAlchemy and Alembic: reflection, a migration that Alembic writes by itself, reads and writes."""

import sys

import sqlalchemy as sa
from alembic.autogenerate import compare_metadata, produce_migrations
from alembic.migration import MigrationContext
from alembic.operations import Operations

from steps import step

engine = sa.create_engine(sys.argv[1])


def schema(new):
    """The tables of the application, before and after its change."""
    meta = sa.MetaData()
    sa.Table(
        "author", meta,
        sa.Column("id", sa.Integer, primary_key=True),
        sa.Column("name", sa.String(80 if new else 40), nullable=False, index=True),
        *([sa.Column("born", sa.Date)] if new else []),
    )
    sa.Table(
        "book", meta,
        sa.Column("id", sa.BigInteger, primary_key=True),
        sa.Column("title", sa.Text, unique=True),
        sa.Column("author_id", sa.ForeignKey("author.id", ondelete="CASCADE")),
        sa.Column("price", sa.Numeric(8, 2), sa.CheckConstraint("price > 0", name="paid")),
        sa.Column("made", sa.DateTime(timezone=True), server_default=sa.func.now()),
        sa.Column("tags", sa.ARRAY(sa.Text)),
        sa.Column("more", sa.JSON),
        comment="what is sold",
    )
    return meta


def migrate():
    meta = schema(True)
    with engine.begin() as c:
        context = MigrationContext.configure(c, opts={"compare_type": True})
        todo = produce_migrations(context, meta)
        ops = Operations(context)
        for change in todo.upgrade_ops.ops:
            for op in getattr(change, "ops", [change]):
                ops.invoke(op)
    with engine.connect() as c:
        return compare_metadata(MigrationContext.configure(c, opts={"compare_type": True}), meta)


def reflected():
    i = sa.inspect(engine)
    of = [i.get_columns, i.get_pk_constraint, i.get_foreign_keys, i.get_indexes,
          i.get_unique_constraints, i.get_check_constraints, i.get_table_comment]
    return {t: [f(t) for f in of] for t in sorted(i.get_table_names())}


def rows():
    meta = schema(True)
    author, book = meta.tables["author"], meta.tables["book"]
    with engine.begin() as c:
        one = c.execute(author.insert().returning(author.c.id), {"name": "a"}).scalar_one()
        c.execute(book.insert(), [
            {"title": f"t{n}", "author_id": one, "price": n + 1, "tags": ["x", None], "more": {"n": n}}
            for n in range(3)
        ])
        c.execute(book.update().where(book.c.title == "t1").values(price=book.c.price * 2))
        query = sa.select(author.c.name, sa.func.sum(book.c.price), sa.func.count()).join(book)
        got = c.execute(query.group_by(author.c.name)).all()
        c.execute(author.delete())
        return [tuple(r) for r in got], c.execute(sa.select(sa.func.count()).select_from(book)).scalar()


step("sqlalchemy", "create", lambda: schema(False).create_all(engine))
step("sqlalchemy", "create again", lambda: schema(False).create_all(engine))
step("alembic", "migrate", migrate)
step("sqlalchemy", "reflect", reflected)
step("sqlalchemy", "rows", rows)
step("sqlalchemy", "drop", lambda: schema(True).drop_all(engine))

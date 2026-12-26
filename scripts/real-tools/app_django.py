"""Django: its own migrations, those of a model that changes, `inspectdb`, reads and writes."""

import io
import sys
from urllib.parse import urlparse

import django
from django.conf import settings

import steps

at = urlparse(sys.argv[1])
settings.configure(
    DATABASES={"default": {
        "ENGINE": "django.db.backends.postgresql", "NAME": at.path[1:], "USER": at.username,
        "PASSWORD": at.password or "", "HOST": at.hostname, "PORT": at.port,
    }},
    INSTALLED_APPS=["django.contrib.auth", "django.contrib.contenttypes", "django.contrib.sessions"],
    USE_TZ=True,
)
django.setup()

from django.contrib.auth.models import Group, User  # noqa: E402
from django.core.management import call_command  # noqa: E402
from django.db import connection, models, transaction  # noqa: E402
from django.db.models import Count, F, Q  # noqa: E402


def step(tool, name, run):
    """A step on a connection of its own, or one that failed in a transaction spoils the next."""
    connection.close()
    steps.step(tool, name, run)


def told(command, *args):
    out = io.StringIO()
    call_command(command, *args, stdout=out, verbosity=1)
    return out.getvalue().splitlines()


class Item(models.Model):
    code = models.IntegerField()
    size = models.IntegerField(default=1)

    class Meta:
        app_label = "shop"


def field(name, of):
    of.set_attributes_from_name(name)
    of.model = Item
    return of


def change():
    with connection.schema_editor() as e:
        e.create_model(Item)
        e.add_field(Item, field("note", models.TextField(null=True)))
        e.add_field(Item, field("price", models.DecimalField(max_digits=8, decimal_places=2, default=0)))
        e.alter_field(Item, field("code", models.IntegerField()), field("code", models.BigIntegerField()))
        e.add_index(Item, models.Index(fields=["code", "size"], name="item_code_size"))
        e.add_constraint(Item, models.UniqueConstraint(fields=["code"], name="item_code"))
        e.add_constraint(Item, models.CheckConstraint(condition=Q(size__gt=0), name="item_size"))
        e.remove_field(Item, field("note", models.TextField(null=True)))


def add_index(index):
    with connection.schema_editor() as e:
        e.add_index(Item, index)


def rows():
    group = Group.objects.create(name="g")
    users = User.objects.bulk_create(User(username=f"u{n}", first_name="A" * n) for n in range(5))
    group.user_set.add(*users[:3])
    User.objects.filter(username="u1").update(last_name=F("username"))
    User.objects.update_or_create(username="u9", defaults={"email": "a@b.c"})
    with transaction.atomic():
        locked = User.objects.select_for_update().filter(username__startswith="u").count()
    found = User.objects.filter(username__icontains="U", groups__name="g").order_by("-username")
    sizes = Group.objects.annotate(n=Count("user")).values_list("name", "n")
    return locked, list(found.values_list("username", "last_name")), list(sizes), User.objects.all().delete()[0]


def constraints():
    with connection.cursor() as c:
        found = connection.introspection.get_constraints(c, Item._meta.db_table)
    return {k: {a: b for a, b in v.items() if a != "definition"} for k, v in sorted(found.items())}


step("django", "migrate", lambda: told("migrate", "--no-color"))
step("django", "migrate again", lambda: told("migrate", "--no-color"))
step("django", "change a table", change)
step("django", "constraints", constraints)
step("django", "inspectdb", lambda: told("inspectdb"))
step("django", "rows", rows)
step("django", "flush", lambda: told("flush", "--no-input"))
step("django", "a descending index", lambda: add_index(models.Index(fields=["-size", "code"], name="item_down")))
step("django", "a partial index",
     lambda: add_index(models.Index(fields=["size"], condition=Q(size__gt=5), name="item_part")))
step("django", "an index with more columns",
     lambda: add_index(models.Index(fields=["size"], include=["code"], name="item_more")))

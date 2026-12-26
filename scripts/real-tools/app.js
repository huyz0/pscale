// Knex, Sequelize, TypeORM, Drizzle and Prisma: what each reads of a schema, a change of it, rows.
const { execFileSync } = require("child_process");
const fs = require("fs");
const url = process.argv[2];
const here = __dirname;

async function step(tool, name, run) {
  try {
    console.log(`${tool} ${name}: ${JSON.stringify((await run()) ?? null)}`);
  } catch (e) {
    const said = String(e.stderr || e.message || e).split("\n").filter((l) => /error|ERROR|not supported/.test(l));
    console.log(`${tool} ${name}: ERROR ${(said[0] || String(e.message).trim().split("\n").pop()).trim()}`);
  }
}
// The columns of a table by name: these tools ask for them in no order.
const byName = (columns) => Object.fromEntries(Object.entries(columns).sort(([a], [b]) => (a < b ? -1 : 1)));
const without = (row, ...keys) => Object.fromEntries(Object.entries(row).filter(([k]) => !keys.includes(k)));

async function knex() {
  const k = require("knex")({ client: "pg", connection: url });
  await step("knex", "create", async () => {
    await k.schema.createTable("person", (t) => {
      t.increments();
      t.string("name").notNullable().index();
      t.timestamps(true, true);
    });
    await k.schema.createTable("pet", (t) => {
      t.bigIncrements();
      t.integer("person_id").references("person.id").onDelete("CASCADE");
      t.enu("kind", ["cat", "dog"]);
      t.jsonb("more").defaultTo("{}");
    });
    return [await k.schema.hasTable("person"), byName(await k("person").columnInfo())];
  });
  await step("knex", "alter", async () => {
    await k.schema.alterTable("person", (t) => {
      t.integer("age").defaultTo(1);
      t.string("name", 40).notNullable().alter();
      t.unique(["name", "age"]);
      t.renameColumn("age", "years");
    });
    return byName(await k("person").columnInfo());
  });
  await step("knex", "rows", async () => {
    await k("person").insert([{ name: "a" }, { name: "b" }]);
    await k("person").insert({ name: "a", years: 1 }).onConflict(["name", "years"]).merge({ years: 2 });
    await k.transaction((t) => t("pet").insert({ person_id: 1, kind: "cat", more: { a: [1] } }));
    const rows = await k("person").leftJoin("pet", "person.id", "person_id").select("name", "years", "kind", "more").orderBy("name");
    return [rows, await k("person").where("name", "a").del()];
  });
  await step("knex", "drop", () => k.schema.dropTable("pet").dropTable("person"));
  await k.destroy();
}

async function sequelize() {
  const { Sequelize, DataTypes } = require("sequelize");
  const s = new Sequelize(url, { logging: false });
  const User = s.define("user", { name: { type: DataTypes.STRING, unique: true }, tags: DataTypes.ARRAY(DataTypes.TEXT) });
  const Post = s.define("post", { title: { type: DataTypes.STRING(50), allowNull: false } }, { indexes: [{ fields: ["title"] }] });
  User.hasMany(Post);
  Post.belongsTo(User);
  await step("sequelize", "sync", async () => void (await s.sync()));
  await step("sequelize", "sync, altering", async () => void (await s.sync({ alter: true })));
  await step("sequelize", "read the schema", async () => {
    const q = s.getQueryInterface();
    return [(await q.showAllTables()).sort(), byName(await q.describeTable("posts")), (await q.showIndex("posts")).map((i) => without(i, "definition"))];
  });
  await step("sequelize", "rows", async () => {
    const u = await User.create({ name: "x", tags: ["a", "b"] });
    await Post.bulkCreate([{ title: "1", userId: u.id }, { title: "2", userId: u.id }]);
    const [, made] = await User.upsert({ name: "x", tags: [] });
    const all = await User.findAndCountAll({ include: Post, order: [[Post, "title", "DESC"]] });
    return [made, all.count, all.rows.map((r) => [r.name, r.tags, r.posts.map((p) => p.title)])];
  });
  await step("sequelize", "an enum", async () => {
    s.define("mood", { of: DataTypes.ENUM("sad", "ok") });
    await s.models.mood.sync();
  });
  await s.close();
}

async function typeorm() {
  require("reflect-metadata");
  const { DataSource, EntitySchema } = require("typeorm");
  const entity = (wide) => new EntitySchema({
    name: "thing",
    columns: {
      id: { type: Number, primary: true, generated: true },
      name: { type: String, unique: true, length: wide ? 80 : 40 },
      ...(wide ? { size: { type: "numeric", precision: 8, scale: 2, nullable: true, default: 1 } } : {}),
    },
    indices: wide ? [{ name: "by_size", columns: ["size", "name"] }] : [],
  });
  const open = async (wide) => new DataSource({ type: "postgres", url, entities: [entity(wide)], synchronize: true }).initialize();
  await step("typeorm", "create", async () => (await open(false)).destroy());
  await step("typeorm", "change", async () => (await open(true)).destroy());
  await step("typeorm", "nothing left to do", async () => {
    const d = await open(true);
    const left = await d.driver.createSchemaBuilder().log();
    await d.destroy();
    return left.upQueries.map((q) => q.query);
  });
  await step("typeorm", "rows", async () => {
    const d = await open(true);
    const r = d.getRepository("thing");
    await r.save([{ name: "x" }, { name: "y", size: 2 }]);
    await r.upsert({ name: "x", size: 5 }, ["name"]);
    const got = [await r.find({ order: { name: "ASC" } }), await r.countBy({ size: 5 })];
    await d.destroy();
    return got;
  });
}

function command(name, args, env = {}) {
  const run = (cmd) => execFileSync(cmd, args, { cwd: process.cwd(), env: { ...process.env, ...env }, encoding: "utf8", stdio: "pipe", timeout: 120000 });
  return run(`${here}/node_modules/.bin/${name}`);
}

async function drizzle() {
  const last = 'n:integer("n").default(3),at:timestamp("at").defaultNow(),';
  const push = (columns) => {
    fs.writeFileSync("schema.js", `const {pgTable,serial,text,integer,index,timestamp}=require("${here}/node_modules/drizzle-orm/pg-core");
exports.note=pgTable("note",{id:serial("id").primaryKey(),body:text("body").notNull(),${columns}},(t)=>[index("note_body").on(t.body)]);`);
    const said = command("drizzle-kit", ["push", "--force", "--dialect=postgresql", "--schema=schema.js", `--url=${url}`]);
    return /Changes applied|No changes/.exec(said)?.[0] ?? said.slice(-200);
  };
  await step("drizzle", "push", () => push(""));
  await step("drizzle", "push a change", () => push(last));
  await step("drizzle", "push again", () => push(last));
  await step("drizzle", "pull", () => {
    command("drizzle-kit", ["pull", "--dialect=postgresql", "--out=pulled", `--url=${url}`]);
    return fs.readFileSync("pulled/schema.ts", "utf8").split("\n");
  });
  await step("drizzle", "rows", async () => {
    const { note } = require(`${process.cwd()}/schema.js`);
    const { drizzle: open } = require("drizzle-orm/node-postgres");
    const { eq, gt, sql } = require("drizzle-orm");
    const pool = new (require("pg").Pool)({ connectionString: url });
    const db = open(pool, { schema: { note } });
    try {
      const made = await db.insert(note).values([{ body: "a" }, { body: "b", n: 9 }]).returning({ id: note.id, n: note.n });
      const again = { target: note.id, set: { body: sql`excluded.body || '!'` } };
      await db.insert(note).values({ id: made[0].id, body: "c" }).onConflictDoUpdate(again);
      await db.transaction((t) => t.update(note).set({ n: sql`${note.n} + 1` }).where(eq(note.body, "b")));
      const found = await db.query.note.findMany({ columns: { at: false }, orderBy: note.id });
      const counted = await db.select({ n: sql`count(*)::int` }).from(note).where(gt(note.n, 3));
      return [made, found, counted, (await db.delete(note).returning({ id: note.id })).length];
    } finally {
      await pool.end();
    }
  });
}

async function prisma() {
  const env = { DATABASE_URL: url, PRISMA_HIDE_UPDATE_MESSAGE: "1" };
  const schema = (more) => fs.writeFileSync("schema.prisma", `datasource db {\n provider = "postgresql"\n url = env("DATABASE_URL")\n}
generator client {\n provider = "prisma-client-js"\n output = "./client"\n}
model Shelf {\n id Int @id @default(autoincrement())\n name String @unique @db.VarChar(40)\n books Volume[]\n}
model Volume {\n id BigInt @id @default(autoincrement())\n title String\n shelf Shelf @relation(fields: [shelfId], references: [id], onDelete: Cascade)\n shelfId Int\n ${more}\n @@index([title])\n}`);
  await step("prisma", "db push", () => {
    schema("");
    command("prisma", ["db", "push", "--skip-generate", "--schema=schema.prisma"], env);
  });
  await step("prisma", "push a change", () => {
    schema("price Decimal? @db.Decimal(8, 2)\n made DateTime @default(now())");
    command("prisma", ["db", "push", "--skip-generate", "--accept-data-loss", "--schema=schema.prisma"], env);
  });
  await step("prisma", "db pull", () => {
    command("prisma", ["db", "pull", "--force", "--schema=schema.prisma"], env);
    return fs.readFileSync("schema.prisma", "utf8").split("\n");
  });
  await step("prisma", "rows", async () => {
    command("prisma", ["generate", "--schema=schema.prisma"], env);
    process.env.DATABASE_URL = url;
    const db = new (require(`${process.cwd()}/client`).PrismaClient)({ log: [] });
    const text = (rows) => JSON.parse(JSON.stringify(rows, (k, v) => (typeof v === "bigint" ? Number(v) : k === "made" ? "a time" : v)));
    try {
      const books = { create: [{ title: "a", price: "1.50" }, { title: "b" }] };
      const made = await db.shelf.create({ data: { name: "x", Volume: books }, include: { Volume: true } });
      const put = await db.shelf.upsert({ where: { name: "x" }, update: { name: "y" }, create: { name: "z" } });
      await db.$transaction([db.volume.updateMany({ where: { title: "b" }, data: { price: { set: 7 } } })]);
      const found = await db.volume.findMany({ where: { Shelf: { name: "y" }, price: { gt: 1 } }, orderBy: { title: "desc" } });
      const sums = await db.volume.groupBy({ by: ["shelfId"], _sum: { price: true }, _count: true });
      return text([made, put, found, sums, await db.shelf.deleteMany(), await db.volume.count()]);
    } finally {
      await db.$disconnect();
    }
  });
}

const all = { knex, sequelize, typeorm, drizzle, prisma };
all[process.argv[3]]().catch((e) => console.log(`${process.argv[3]}: ERROR ${e.message}`));

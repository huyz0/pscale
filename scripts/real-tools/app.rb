# Rails' ActiveRecord: a schema, a change of it, the dump of it, rows.
gem "activerecord", "8.1.4.1"
gem "pg", "1.7.1"
require "active_record"
require "stringio"

def step(name)
  puts "rails #{name}: #{yield.inspect}"
rescue StandardError => e
  puts "rails #{name}: ERROR #{e.message.lines.first.strip}"
end

ActiveRecord::Base.establish_connection(ARGV[0])
ActiveRecord::Migration.verbose = false
C = ActiveRecord::Base.connection

class Owner < ActiveRecord::Base
  has_many :boats
end

class Boat < ActiveRecord::Base
  belongs_to :owner
end

step("create") do
  ActiveRecord::Schema.define(version: 1) do
    create_table(:owners) { |t| t.string :name, null: false, index: { unique: true }; t.timestamps }
    create_table(:boats) do |t|
      t.references :owner, foreign_key: { on_delete: :cascade }
      t.string :name, limit: 30
      t.jsonb :more, default: {}
      t.text :tags, array: true
      t.check_constraint "char_length(name) > 0", name: "named"
    end
  end
  C.tables.sort
end
step("change") do
  ActiveRecord::Schema.define(version: 2) do
    add_column :boats, :length, :decimal, precision: 6, scale: 2, default: 1
    change_column :boats, :name, :string, limit: 60
    change_column_null :boats, :name, false, "none"
    rename_column :boats, :length, :metres
    add_index :boats, %i[name metres]
    remove_column :boats, :tags
    rename_table :boats, :ships
    rename_table :ships, :boats
  end
  C.columns(:boats).map { |c| [c.name, c.sql_type, c.null, c.default] }
end
step("read the schema") do
  C.tables.sort.map do |t|
    [t, C.indexes(t).map { |i| [i.name, i.columns, i.unique] }, C.primary_keys(t),
     C.foreign_keys(t).map(&:to_h), C.check_constraints(t).map { |k| [k.name, k.expression] }]
  end
end
step("dump the schema") do
  out = StringIO.new
  ActiveRecord::SchemaDumper.dump(ActiveRecord::Base.connection_pool, out)
  # The two extensions that this server has built in.
  out.string.lines.map(&:chomp).grep_v(/enable_extension "(vector|pg_textsearch)"/)
end
step("rows") do
  [Owner, Boat].each(&:reset_column_information)
  o = Owner.create!(name: "x")
  o.boats.create!([{ name: "a", more: { k: [1] } }, { name: "b", metres: 9.5 }])
  Owner.upsert_all([{ name: "x" }, { name: "y" }], unique_by: :name)
  found = Owner.includes(:boats).where(boats: { metres: 9.5 }).map { |w| [w.name, w.boats.map(&:name)] }
  same = begin
    Owner.create!(name: "x")
  rescue ActiveRecord::RecordNotUnique => e
    e.class.name
  end
  locked = Owner.transaction { Owner.lock.order(:name).pluck(:name) }
  [found, same, locked, Boat.group(:owner_id).count.size, Owner.find_each.map(&:name), o.destroy.name]
end
step("a descending index") { C.add_index(:boats, %i[name metres], order: { metres: :desc }, name: "down") && nil }
step("a partial index") { C.add_index(:boats, :metres, where: "metres > 5", name: "part") && nil }

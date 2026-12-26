// GORM: a schema, a change of it, what it reads of one, rows.
package main

import (
	"encoding/json"
	"fmt"
	"os"
	"sort"
	"time"

	"gorm.io/driver/postgres"
	"gorm.io/gorm"
	"gorm.io/gorm/clause"
	"gorm.io/gorm/logger"
)

type crewBefore struct {
	ID   uint
	Name string `gorm:"size:40;index"`
}

func (crewBefore) TableName() string { return "crews" }

type crew struct {
	ID        uint
	Name      string  `gorm:"size:80;uniqueIndex:one"`
	Pay       float64 `gorm:"type:numeric(8,2);check:pay >= 0;default:1"`
	CreatedAt time.Time
	Tasks     []task `gorm:"constraint:OnDelete:CASCADE"`
}

type task struct {
	ID     uint
	CrewID uint
	Title  string `gorm:"not null;default:'none';index:by_title,priority:1"`
}

func step(name string, run func() (any, error)) {
	got, err := run()
	if err != nil {
		fmt.Printf("gorm %s: ERROR %s\n", name, err)
		return
	}
	text, _ := json.Marshal(got)
	fmt.Printf("gorm %s: %s\n", name, text)
}

func main() {
	quiet := logger.Default.LogMode(logger.Silent)
	db, err := gorm.Open(postgres.Open(os.Args[1]), &gorm.Config{Logger: quiet})
	if err != nil {
		fmt.Println("gorm open: ERROR", err)
		return
	}
	step("create", func() (any, error) { return nil, db.AutoMigrate(&crewBefore{}) })
	step("change", func() (any, error) { return nil, db.AutoMigrate(&crew{}, &task{}) })
	step("change again", func() (any, error) { return nil, db.AutoMigrate(&crew{}, &task{}) })
	step("read the schema", func() (any, error) {
		m := db.Migrator()
		types, err := m.ColumnTypes("crews")
		if err != nil {
			return nil, err
		}
		// GORM gives the columns and the indexes in no order.
		sort.Slice(types, func(i, j int) bool { return types[i].Name() < types[j].Name() })
		var out []any
		for _, t := range types {
			length, _ := t.Length()
			null, _ := t.Nullable()
			value, _ := t.DefaultValue()
			out = append(out, []any{t.Name(), t.DatabaseTypeName(), length, null, value})
		}
		indexes, err := m.GetIndexes("crews")
		sort.Slice(indexes, func(i, j int) bool { return indexes[i].Name() < indexes[j].Name() })
		for _, i := range indexes {
			unique, _ := i.Unique()
			out = append(out, []any{i.Name(), i.Columns(), unique})
		}
		return append(out, m.HasConstraint(&crew{}, "Tasks")), err
	})
	step("rows", func() (any, error) {
		one := crew{Name: "a", Tasks: []task{{Title: "x"}, {}}}
		if err := db.Create(&one).Error; err != nil {
			return nil, err
		}
		again := db.Clauses(clause.OnConflict{Columns: []clause.Column{{Name: "name"}}, DoUpdates: clause.AssignmentColumns([]string{"pay"})})
		if err := again.Create(&crew{Name: "a", Pay: 5}).Error; err != nil {
			return nil, err
		}
		var found []crew
		if err := db.Preload("Tasks").Where("pay > ?", 2).Find(&found).Error; err != nil {
			return nil, err
		}
		gone := db.Delete(&found)
		return []any{len(found), found[0].Tasks, gone.RowsAffected}, gone.Error
	})
	step("drop", func() (any, error) { return nil, db.Migrator().DropTable(&task{}, &crew{}) })
}

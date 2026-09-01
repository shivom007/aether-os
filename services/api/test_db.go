package main
import (
	"fmt"
	"github.com/glebarez/sqlite"
	"gorm.io/gorm"
)
type Volume struct {
	ID string
	Name string
	Type string
	TargetProviderID *uint
}
func main() {
	db, _ := gorm.Open(sqlite.Open("aether.db"), &gorm.Config{})
	var vols []Volume
	db.Find(&vols)
	for _, v := range vols {
		provider := "nil"
		if v.TargetProviderID != nil {
			provider = fmt.Sprintf("%d", *v.TargetProviderID)
		}
		fmt.Printf("ID: %s, Name: %s, Type: %s, Provider: %s\n", v.ID, v.Name, v.Type, provider)
	}
}

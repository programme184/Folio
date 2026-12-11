package main

import (
	"bufio"
	"encoding/json"
	"fmt"
	"os"
)

type Event struct {
	ID   *string `json:"id"`
	Seq  *int64  `json:"seq"`
	Type *string `json:"type"`
}

type Result struct {
	Count     int64 `json:"count"`
	SeqSum    int64 `json:"seq_sum"`
	IDBytes   int64 `json:"id_bytes"`
	Assistant int64 `json:"assistant"`
}

func main() {
	file, err := os.Open(os.Args[1])
	if err != nil {
		panic(err)
	}
	defer file.Close()
	reader := bufio.NewReaderSize(file, 256*1024)
	var result Result
	for {
		line, readErr := reader.ReadBytes('\n')
		if len(line) > 0 {
			var event Event
			if json.Unmarshal(line, &event) == nil && event.ID != nil && event.Seq != nil && event.Type != nil {
				result.Count++
				result.SeqSum += *event.Seq
				result.IDBytes += int64(len(*event.ID))
				if *event.Type == "assistant" {
					result.Assistant++
				}
			}
		}
		if readErr != nil {
			break
		}
	}
	output, err := json.Marshal(result)
	if err != nil {
		panic(err)
	}
	fmt.Println(string(output))
}

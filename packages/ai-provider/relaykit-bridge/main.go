package main

/*
#include <stdlib.h>
#include <stdint.h>
*/
import "C"

import (
	"encoding/json"
	"runtime/cgo"
	"unsafe"
)

func main() {}

//export velune_relaykit_call
func velune_relaykit_call(handle C.uintptr_t, data *C.char, size C.size_t) (output *C.char) {
	defer func() {
		if recover() != nil {
			output = C.CString(`{"error":"relaykit_panic"}`)
		}
	}()
	var cmd command
	if uint64(size) > uint64(^uint32(0)>>1) || json.Unmarshal(C.GoBytes(unsafe.Pointer(data), C.int(size)), &cmd) != nil {
		return C.CString(`{"error":"bridge_input"}`)
	}
	var result reply
	var err error
	if cmd.Op == "prepare" {
		var prepared *session
		prepared, result, err = prepare(cmd)
		if err == nil {
			result.Handle = uint64(cgo.NewHandle(prepared))
		}
	} else {
		result, err = cgo.Handle(handle).Value().(*session).convert(cmd)
	}
	if err != nil {
		code := "relaykit_conversion"
		if err.Error() == "truncated" {
			code = "truncated"
		}
		result = reply{Error: code}
	}
	encoded, err := json.Marshal(result)
	if err != nil {
		return C.CString(`{"error":"bridge_output"}`)
	}
	return C.CString(string(encoded))
}

//export velune_relaykit_release
func velune_relaykit_release(handle C.uintptr_t) { cgo.Handle(handle).Delete() }

//export velune_relaykit_free
func velune_relaykit_free(data *C.char) { C.free(unsafe.Pointer(data)) }

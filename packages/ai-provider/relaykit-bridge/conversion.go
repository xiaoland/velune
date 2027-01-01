package main

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"io"
	"strings"

	"github.com/QuantumNous/new-api/relaykit/dto"
	"github.com/QuantumNous/new-api/relaykit/relayconvert"
	"github.com/QuantumNous/new-api/relaykit/types"
)

type command struct {
	Op    string            `json:"op"`
	From  types.RelayFormat `json:"from"`
	To    types.RelayFormat `json:"to"`
	Body  json.RawMessage   `json:"body"`
	CLI   bool              `json:"cli"`
	Limit uint32            `json:"limit"`
	Model string            `json:"model"`
	Event string            `json:"event"`
	Data  string            `json:"data"`
}

type note struct {
	Code  string `json:"code"`
	Field string `json:"field"`
}
type reply struct {
	Handle uint64 `json:"handle,omitempty"`
	Body   any    `json:"body,omitempty"`
	Events []any  `json:"events,omitempty"`
	Notes  []note `json:"notes,omitempty"`
	Error  string `json:"error,omitempty"`
	Done   bool   `json:"done,omitempty"`
}

func notes(ds []types.ConversionDiagnostic) []note {
	result := make([]note, 0, len(ds))
	for _, d := range ds {
		result = append(result, note{d.Code, "relaykit"})
	}
	return result
}
func decode(format types.RelayFormat, data []byte, request, stream bool) (any, error) {
	var value any
	switch format {
	case types.RelayFormatOpenAI:
		if request {
			value = &dto.GeneralOpenAIRequest{}
		} else if stream {
			value = &dto.ChatCompletionsStreamResponse{}
		} else {
			value = &dto.OpenAITextResponse{}
		}
	case types.RelayFormatOpenAIResponses:
		if request {
			value = &dto.OpenAIResponsesRequest{}
		} else if stream {
			value = &dto.ResponsesStreamResponse{}
		} else {
			value = &dto.OpenAIResponsesResponse{}
		}
	case types.RelayFormatClaude:
		if request {
			value = &dto.ClaudeRequest{}
		} else {
			value = &dto.ClaudeResponse{}
		}
	case types.RelayFormatGemini:
		if request {
			value = &dto.GeminiChatRequest{}
		} else {
			value = &dto.GeminiChatResponse{}
		}
	default:
		return nil, errors.New("protocol")
	}
	if err := json.Unmarshal(data, value); err != nil {
		return nil, err
	}
	return value, nil
}
func object(data []byte) (map[string]any, error) {
	var value map[string]any
	decoder := json.NewDecoder(bytes.NewReader(data))
	decoder.UseNumber()
	if err := decoder.Decode(&value); err != nil || value == nil {
		return nil, errors.New("object")
	}
	if decoder.Decode(new(any)) != io.EOF {
		return nil, errors.New("object")
	}
	return value, nil
}

func (s *session) convert(cmd command) (reply, error) {
	ctx := context.Background()
	switch cmd.Op {
	case "response":
		value, err := object(cmd.Body)
		if err != nil {
			return reply{}, err
		}
		if err := s.observe(value, false); err != nil {
			return reply{}, err
		}
		response, err := decode(s.to, cmd.Body, false, false)
		if err != nil {
			return reply{}, err
		}
		result, err := relayconvert.ConvertResponse(ctx, s.meta, s.from, response)
		if err != nil {
			return reply{}, err
		}
		output, err := s.output(result.Value)
		return reply{Body: output, Notes: s.responseNotes(result.Diagnostics)}, err
	case "stream":
		var err error
		s.stream, err = relayconvert.NewResponseStreamState(s.to, s.from, relayconvert.ResponseStreamOptions{Model: cmd.Model, IncludeUsage: true, EmitSequenceNumber: true})
		return reply{}, err
	case "push":
		if s.terminal || s.finalized || strings.TrimSpace(cmd.Data) == "" {
			return reply{}, nil
		}
		if strings.TrimSpace(cmd.Data) == "[DONE]" {
			if s.to != types.RelayFormatOpenAI {
				return reply{}, errors.New("unexpected_done")
			}
			if !s.finishSeen {
				return reply{}, errors.New("truncated")
			}
			s.terminal = true
			return reply{}, nil
		}
		value, err := object([]byte(cmd.Data))
		if err != nil {
			return reply{}, err
		}
		if cmd.Event == "error" {
			return reply{}, errors.New("upstream_error")
		}
		if value["type"] == nil && cmd.Event != "" && (s.to == types.RelayFormatClaude || s.to == types.RelayFormatOpenAIResponses) {
			value["type"] = cmd.Event
		}
		if err := s.observe(value, true); err != nil {
			return reply{}, err
		}
		if s.to == types.RelayFormatClaude {
			for _, owner := range []map[string]any{child(value, "message"), value} {
				usage := child(owner, "usage")
				if usage == nil {
					continue
				}
				for key, previous := range s.claudeUsage {
					if _, present := usage[key]; !present {
						usage[key] = previous
					} else if key == "cache_creation" {
						if current := child(usage, key); current != nil {
							for field, count := range child(s.claudeUsage, key) {
								if _, present := current[field]; !present {
									current[field] = count
								}
							}
						}
					}
				}
				s.claudeUsage = usage
			}
		}
		data, err := json.Marshal(value)
		if err != nil {
			return reply{}, err
		}
		response, err := decode(s.to, data, false, true)
		if err != nil {
			return reply{}, err
		}
		results, err := relayconvert.ConvertStreamResponseChunk(ctx, s.meta, s.stream, response)
		if err != nil {
			return reply{}, err
		}
		return s.events(results)
	case "finish":
		if s.finalized {
			return reply{}, nil
		}
		if !s.terminal && !(s.to == types.RelayFormatOpenAI && s.finishSeen) &&
			!(s.to == types.RelayFormatGemini && s.geminiFinished()) {
			return reply{}, errors.New("truncated")
		}
		results, err := relayconvert.FinalizeStreamResponse(ctx, s.meta, s.stream)
		if err != nil {
			return reply{}, err
		}
		s.finalized = true
		result, err := s.events(results)
		result.Done = s.from == types.RelayFormatOpenAI
		return result, err
	}
	return reply{}, errors.New("operation")
}

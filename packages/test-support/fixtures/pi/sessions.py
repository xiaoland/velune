import json,pathlib,sys,hashlib,uuid
# sessionDir is an explicit native history override. Managed HOME chooses a
# different agentDir for authentication/configuration, not a different index.
root=(pathlib.Path(sys.argv[sys.argv.index('--session-dir')+1]) if '--session-dir' in sys.argv else pathlib.Path(sys.argv[sys.argv.index('--agent-dir')+1])/'sessions').resolve(strict=True)
def native_source(flag):
 path=pathlib.Path(sys.argv[sys.argv.index(flag)+1])
 assert not path.is_symlink()
 path=path.resolve(strict=True)
 assert path.parent==root
 header=json.loads(path.read_text().splitlines()[0])
 assert header['type']=='session' and header['version']==3
 uuid.UUID(header['id'])
 assert pathlib.Path(header['cwd']).is_absolute()
 return path,header
if '--inspect-session' in sys.argv:
 source,header=native_source('--inspect-session')
 path=root.joinpath(source.stem+'-history.json')
 if not path.exists() and (root/'gate').read_text().startswith('fork-plan'):
  # Rebuilt Pi history is an SDK journal, without a synthetic sidecar.
  messages=[]
  for entry in map(json.loads,source.read_text().splitlines()[1:]):
   if entry['type']!='message': continue
   message=entry['message']
   message['id']='pi:'+header['id']+':'+entry['id']+':0'
   messages.append(message)
  path.write_text(json.dumps({'cwd':header['cwd'],'messages':messages}))
 history=json.loads(path.read_text())
 # These synthetic journals have one entry per message, without tool calls.
 ranges=[]
 start=0
 for end,message in enumerate(history['messages'],1):
  reason=message.get('stopReason')
  if message['role']!='assistant' or reason not in ('stop','error','length','aborted'): continue
  user=any(m['role']=='user' for m in history['messages'][start:end])
  record=dict(start=start,end=end,kind='UserTurn' if user else 'Independent',reason=reason)
  if user and message['id'].startswith('pi:'): record['through']=message['id'].split(':')[-2]
  ranges.append(record)
  start=end
 if start<len(history['messages']):
  user=any(m['role']=='user' for m in history['messages'][start:])
  ranges.append(dict(start=start,end=len(history['messages']),kind='UserTurn' if user else 'Independent'))
 history['executionRanges']=ranges
 if '--with-summary' in sys.argv:
  title=root/(source.stem+'-mcp-name')
  history['summary']={'path':str(source),'sessionId':header['id'],'cwd':header['cwd'],'name':title.read_text() if title.exists() else 'Synthetic'}
 print(json.dumps(history))
elif '--export-context' in sys.argv and (root/'gate').read_text().startswith('fork-plan'):
 source,_=native_source('--export-context')
 history=json.loads((root/(source.stem+'-history.json')).read_text())
 messages=[{'role':message['role'],'content':[{'type':'text','text':message['content']}]} for message in history['messages'][:2]]
 print(json.dumps({'messages':messages}))
elif '--rename-session' in sys.argv:
 source,_=native_source('--rename-session')
 (root/(source.stem+'-mcp-name')).write_text(json.load(sys.stdin)['title'])
 source.touch()
 print(json.dumps({'ok':True}))
elif '--fork-session' in sys.argv:
 request=json.load(sys.stdin)
 mode=(root/'gate').read_text()
 if mode=='mcp-management' or mode.startswith('fork-plan'):
  if mode=='fork-plan-reject':
   print(json.dumps({'error':'synthetic explicit refusal','code':'fork_rejected'})); sys.exit(0)
  if request['position']=='turn':
   assert request['entryId']=='prefix-user' and request['throughEntryId']=='prefix-reply'
  source,header=native_source('--fork-session')
  target='fork' if source.stem=='edit' else 'fork-other'
  history=json.loads((root/(source.stem+'-history.json')).read_text()); history['messages']=history['messages'][:2]
  for message in history['messages']: message['id']=message['id'].replace('pi:synthetic:','pi:fork:')
  header.update(id=str(uuid.uuid4()),parentSession=str(source))
  (root/(target+'.jsonl')).write_text(json.dumps(header)+'\n')
  (root/(target+'-history.json')).write_text(json.dumps(history))
  print(json.dumps({'path':str(root/(target+'.jsonl'))})); sys.exit(0)
 assert request['position']=='before'
 if mode=='fallback-stale-before-read':
  (root/'entered-fork-before-read').touch()
  while not (root/'release-fork').exists(): __import__('time').sleep(.005)
 if (mode!='managed-history-test' or request.get('expectedDigest')) and hashlib.sha256((root/'edit.jsonl').read_bytes()).hexdigest()!=request['expectedDigest']:
  print(json.dumps({'error':'source differs from authorized byte digest','code':'fork_rejected'})); sys.exit(0)
 source=json.loads((root/'edit-history.json').read_text()); source['messages']=source['messages'][:2]
 for message in source['messages']: message['id']=message['id'].replace('pi:synthetic:','pi:fork:')
 _,header=native_source('--fork-session')
 header.update(id='00000000-0000-4000-8000-000000000003',parentSession=str(root/'edit.jsonl'))
 (root/'fork.jsonl').write_text(json.dumps(header)+'\n')
 (root/'fork-history.json').write_text(json.dumps(source))
 with (root/'fork-count').open('a') as count: count.write('fork\n')
 if mode=='fallback-association-fail': (root/'app'/'conversation-links.commit-failure').mkdir()
 if mode=='fallback-source':
  (root/'entered-fork').touch()
  while not (root/'release-fork').exists(): __import__('time').sleep(.005)
 if mode=='fallback-sync-fail': print(json.dumps({'error':'原生副本已创建；synthetic target fsync failed','code':'fork_created'}))
 elif mode=='fallback-unknown': print(json.dumps({'error':'synthetic fork outcome unknown; recovery path '+str(root/'fork.jsonl'),'code':'fork_outcome_unknown'}))
 else: print(json.dumps({'path':str(root/'fork.jsonl')}))
elif '--delete-message' in sys.argv:
 request=json.load(sys.stdin); source,_=native_source('--delete-message')
 path=root/(source.stem+'-history.json'); history=json.loads(path.read_text())
 boundary=next(i for i,m in enumerate(history['messages']) if m['id']==request['messageId'])
 history['messages']=history['messages'][:boundary] if request['truncate'] else [m for i,m in enumerate(history['messages']) if i!=boundary]
 history['retainedReplyIds']=[m['id'] for m in history['messages'] if m['role']=='assistant']
 path.write_text(json.dumps(history)); (root/'deleted').touch()
 with (root/'delete-count').open('a') as log: log.write('delete\n')
 if (root/'gate').read_text()=='delete-hold':
  (root/'delete-mutated').touch()
  while not (root/'release-delete').exists(): __import__('time').sleep(.005)
 print(json.dumps({'ok':True}))
else:
 if (root/'hold-index').exists():
  (root/'entered-index').touch()
  while (root/'hold-index').exists(): __import__('time').sleep(.005)
 request=json.load(sys.stdin); wanted=set(request['want']); files=[]
 names=['edit','other','fork','fork-other']
 if (root/'gate').read_text().startswith('fork-plan'):
  names=sorted({path.stem for path in root.glob('*.jsonl')})
 for name in names:
  path=root/(name+'.jsonl')
  if not path.is_file() or path.is_symlink(): continue
  header=json.loads(path.read_text().splitlines()[0])
  assert header['type']=='session' and header['version']==3
  uuid.UUID(header['id'])
  assert pathlib.Path(header['cwd']).is_absolute()
  stat=path.stat()
  files.append({'path':str(path),'sessionId':header['id'],'size':str(stat.st_size),'mtimeNs':str(stat.st_mtime_ns),'cwd':header['cwd']})
 sessions=[]
 for file in files:
  if file['path'] not in wanted and 'pi-session:'+file['sessionId'] not in wanted: continue
  title=root/(pathlib.Path(file['path']).stem+'-mcp-name')
  sessions.append({'path':file['path'],'sessionId':file['sessionId'],'cwd':file['cwd'],'name':title.read_text() if title.exists() else 'Synthetic'})
 print(json.dumps({'contractVersion':3,'files':files,'sessions':sessions}))

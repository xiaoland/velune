import json,pathlib,sys,time,os,base64,socket,threading
if '--validate' in sys.argv: sys.exit(0)
# Follow the same explicit sessionDir override as the history reader; HOME and
# PI_CODING_AGENT_DIR remain the production-selected managed native config root.
root=pathlib.Path(sys.argv[sys.argv.index('--session-dir')+1]).resolve(strict=True)
source=pathlib.Path(sys.argv[sys.argv.index('--session')+1])
assert not source.is_symlink()
source=source.resolve(strict=True); assert source.parent==root
name=source.stem
history=json.loads(root.joinpath(name+'-history.json').read_text()); branched=False
(root/(name+'-pid')).write_text(str(os.getpid()))
(root/(name+'-home')).write_text(os.environ.get('HOME',''))
mode=(root/'gate').read_text(); reject=(root/'reject').read_text()=='yes'
emit_lock=threading.Lock()
def emit(value):
 with emit_lock: print(json.dumps(value),flush=True)
def status(key,value): emit({'type':'extension_ui_request','method':'setStatus','statusKey':key,'statusText':json.dumps(value)})
def held_reply(marker):
 with socket.create_connection(('127.0.0.1', int((root/marker).read_text()))) as fence:
  fence.recv(1)
def projection_sync(request, held=False, live_fork=False, held_title=None):
 messages=history['messages']
 name_file=root/'name-written'
 title=held_title if held_title is not None else (name_file.read_text() if name_file.exists() else 'Synthetic')
 session_id=json.loads(source.read_text().splitlines()[0])['id']
 if held: held_reply('hold-fork-sync')
 status('velune.session-metadata',{'requestId':request['id'],'snapshotVersion':1,'messages':messages,'messageIds':[m['id'] for m in messages],'identityConfirmations':[],'sessionFile':str(source),'sessionId':session_id,'name':title,'cwd':str(root),'createdUnixMs':123456789 if held else None})
 emit({'type':'response','id':request['id'],'command':request['type'],'success':True,'data':{'disposition':'handled'}})
 if live_fork: (root/'fork-sync-replied').touch()
def fork_name(request, held=False):
 if held: held_reply('hold-fork-name')
 rejected=(root/'reject-fork-name').exists()
 if not rejected: (root/'name-written').write_text(request['name'])
 emit({'type':'response','id':request['id'],'command':request['type'],'success':not rejected,'error':'synthetic rename refused' if rejected else None,'data':{}})
 (root/'fork-name-replied').touch()

def gate(phase):
 if name!='edit' or phase!=mode: return False
 (root/('entered-'+phase)).touch()
 while not (root/'release').exists(): time.sleep(.005)
 return reject
tasks=[]
live_model = mode.startswith('live-model')
provider = sys.argv[sys.argv.index('--provider')+1] if '--provider' in sys.argv else 'synthetic'
model = sys.argv[sys.argv.index('--model')+1] if '--model' in sys.argv else 'alpha'
thinking='off'
primary_prompt=None; primary_clear=None; primary_abort=None
compact_request=None
def requests():
 global primary_prompt,primary_clear,primary_abort,compact_request
 if mode not in ('primary-controls', 'compact-recovery'):
  yield from sys.stdin; return
 import select
 buffered=b''
 while True:
  if compact_request is not None and (root/'release-compact').exists():
   emit({'type':'compaction_end','result':{}})
   emit({'type':'response','id':compact_request['id'],'command':'compact','success':True})
   compact_request=None
  if primary_clear is not None and (root/'release-primary-clear').exists():
   emit({'type':'response','id':primary_clear['id'],'command':'clear_queue','success':True,'data':{}}); primary_clear=None
  if primary_abort is not None and (root/'release-primary-abort').exists():
   emit({'type':'agent_settled','aborted':True})
   emit({'type':'response','id':primary_abort['id'],'command':'abort','success':True,'data':{}}); primary_abort=None
  if primary_prompt is not None and (root/'release-primary-fact').exists():
   emit({'type':'response','id':primary_prompt['id'],'command':'prompt','success':True,'data':{'disposition':'queued'}}); primary_prompt=None
  if b'\n' in buffered:
   line,buffered=buffered.split(b'\n',1); yield line.decode('utf-8'); continue
  if not select.select([sys.stdin.fileno()],[],[],.005)[0]: continue
  chunk=os.read(sys.stdin.fileno(),65536)
  if not chunk: return
  buffered+=chunk
for line in requests():
 r=json.loads(line); command=r['type']; data={}
 with root.joinpath(name+'-wire').open('a') as log: log.write(json.dumps(r)+'\n')
 if command=='get_commands' and (mode=='mcp-management' or live_model):
  data={'commands':[{'name':'velune-background-work'}]}
 elif command=='prompt':
  text=r.get('message','')
  if text.startswith('/velune-projection-sync '):
   if not branched and gate('source'):
    emit({'type':'response','id':r['id'],'command':command,'success':False,'error':'synthetic source rejection'}); continue
   if branched and gate('snapshot'):
    emit({'type':'response','id':r['id'],'command':command,'success':False,'error':'synthetic snapshot rejection'}); continue
   live_fork=name=='fork' and r['id'].startswith('velune-pi-')
   if live_fork and (root/'hold-fork-sync').exists() and not (root/'fork-sync-started').exists():
    # Startup reads identity synchronously. Hold the first live snapshot after capturing its title.
    (root/'fork-sync-started').touch()
    name_file=root/'name-written'
    title=name_file.read_text() if name_file.exists() else 'Synthetic'
    threading.Thread(target=projection_sync,args=(r,True,True,title),daemon=True).start()
   else:
    projection_sync(r,live_fork=live_fork)
   continue
  elif text.startswith('/velune-background-work '):
   if mode=='mcp-management' or live_model:
    encoded=text.split(' ',1)[1]; request=json.loads(base64.urlsafe_b64decode(encoded+'='*((-len(encoded))%4)))
    with (root/'mcp-task-wire').open('a') as log: log.write(json.dumps(request)+'\n')
    frame={'version':1,'kind':'snapshot','tasks':tasks,'parentSessionFile':str(source)}
    if live_model: frame['stopTargets']={'taskIds':['one'],'childRunIds':[]}
    if request['operation']=='task_output':
     frame['taskOutput']={'taskId':request['taskId'],'requestId':request['requestId'],'text':'x'*(96*1024),'truncated':False}
    elif request['operation']=='stop_task':
     for task in tasks:
      if task['id']==request['taskId']: task['status']='killed'; task['canStop']=False
    status('velune.background-work-v1',frame)
   else: status('velune.background-work-v1',{'version':1,'kind':'unsupported','supported':False,'tasks':[]})
   data={'disposition':'handled'}
  elif text.startswith('/velune-rewind '):
   if mode.startswith('fallback'):
    status('velune.rewind',{'entryId':text.split(' ',1)[1],'fallback':'synthetic safe precheck','unmodified':True,'reason':'prefix_context_edit'})
    emit({'type':'response','id':r['id'],'command':command,'success':True,'data':{'disposition':'handled'}}); continue
   if gate('branch'):
    emit({'type':'response','id':r['id'],'command':command,'success':False,'error':'synthetic branch rejection'}); continue
   history['messages']=history['messages'][:2]; branched=True
   root.joinpath(name+'-history.json').write_text(json.dumps(history))
   status('velune.rewind',{'entryId':text.split(' ',1)[1]}); data={'disposition':'handled'}
  else:
   if mode=='managed-history-test':
    (root/'delivered-settings').write_text(json.dumps({'provider':provider,'model':model,'effort':thinking}))
    emit({'type':'response','id':r['id'],'command':command,'success':True,'data':{'disposition':'started'}})
    emit({'type':'agent_start'})
    message={'id':'pi:synthetic:replacement:0','role':'user','content':text}
    emit({'type':'message_start','message':message}); emit({'type':'message_end','message':message})
    emit({'type':'agent_settled','aborted':False}); continue
   if mode in ('queue-stop','queue-length') and name=='edit':
    emit({'type':'response','id':r['id'],'command':'prompt','success':True,'data':{'disposition':'started'}})
    emit({'type':'agent_start'})
    user={'role':'user','content':[{'type':'text','text':text}]}
    assistant={'role':'assistant','content':[{'type':'text','text':'synthetic reply'}],'stopReason':mode.split('-')[1] if text=='first' else 'stop'}
    emit({'type':'message_start','message':user}); emit({'type':'message_end','message':user})
    if text=='first':
     (root/'entered-first').touch()
     while not (root/'release').exists(): time.sleep(.005)
    emit({'type':'message_start','message':assistant}); emit({'type':'message_end','message':assistant})
    history['messages'].extend((dict(user,id='user-'+text),dict(assistant,id='reply-'+text)))
    root.joinpath(name+'-history.json').write_text(json.dumps(history))
    emit({'type':'agent_settled','aborted':False})
    if text=='next': (root/'entered-next').touch()
    continue
   if mode in ('mcp-management','steer-reject') or live_model:
    emit({'type':'response','id':r['id'],'command':command,'success':True,'data':{'disposition':'started'}})
    emit({'type':'agent_start'})
    message={'id':f'pi:synthetic:{r["id"]}:0' if live_model else 'pi:synthetic:replacement:0','role':'user','content':text}
    history['messages'].append(message)
    root.joinpath(name+'-history.json').write_text(json.dumps(history))
    emit({'type':'message_start','message':message}); emit({'type':'message_end','message':message})
    if text=='hold parent for tasks' and mode=='steer-reject':
     pass
    elif text=='hold parent for tasks':
     tasks=[{'id':task,'kind':'shell','description':task,'status':'running','canStop':task=='one','canReadOutput':True} for task in ('one','two')]
     status('velune.background-work-v1',{'version':1,'kind':'snapshot','tasks':tasks,'parentSessionFile':str(source)})
    elif live_model:
     (root/'next-model').write_text(f'{provider}/{model}')
     (root/'next-model-written').touch()
    if live_model:
     reply={'role':'assistant','content':[{'type':'text','text':'finished'}],'stopReason':'stop','provider':provider,'model':model}
     emit({'type':'message_start','message':reply}); emit({'type':'message_end','message':reply})
     emit({'type':'agent_settled','aborted':False})
    elif text!='hold parent for tasks': emit({'type':'agent_settled'})
    continue
   if name=='fork' and mode in ('fallback-prompt-reject','fallback-prompt-eof'):
    if mode=='fallback-prompt-eof': sys.exit(0)
    emit({'type':'response','id':r['id'],'command':command,'success':False,'error':'synthetic prompt rejection'}); continue
   if text=='synthetic fail connection':
    print('{',flush=True); (root/'failed-emitted').touch(); continue
   if mode=='writer' and name=='edit':
    (root/'writer-prompt-read').touch(); continue
   if mode=='primary-controls' and name=='edit':
    primary_prompt=r
    emit({'type':'agent_start'})
    message={'id':'pi:synthetic:replacement:0','role':'user','content':text}
    history['messages'].append(message); root.joinpath(name+'-history.json').write_text(json.dumps(history))
    emit({'type':'message_start','message':{'role':'user','content':text}})
    emit({'type':'extension_ui_request','method':'confirm','id':'primary-confirm','title':'Synthetic same-session question'})
    (root/'primary-prompt-read').touch(); continue
   if mode in ('composed-send','composed-reject') and name=='edit':
    if mode=='composed-send': emit({'type':'agent_start'})
    (root/'entered-composed-send').touch()
    while not (root/'release-composed-send').exists(): time.sleep(.005)
    if mode=='composed-reject':
     emit({'type':'response','id':r['id'],'command':command,'success':False,'error':'synthetic prompt rejection'}); continue
    emit({'type':'response','id':r['id'],'command':command,'success':True,'data':{'disposition':'queued'}}); continue
   if mode in ('prompt-budget-model','prompt-budget-form') and name=='edit':
    emit({'type':'agent_start'})
    message={'id':'pi:synthetic:replacement:0','role':'user','content':text}
    history['messages'].append(message); root.joinpath(name+'-history.json').write_text(json.dumps(history))
    native_event={'role':'user','content':text}
    emit({'type':'message_start','message':native_event}); emit({'type':'message_end','message':native_event})
    if mode=='prompt-budget-form': emit({'type':'extension_ui_request','method':'confirm','id':'edit-confirm','title':'Synthetic pending human confirmation'})
    (root/'entered-long-prompt').touch()
    while not (root/'release-preflight').exists(): time.sleep(.005)
    emit({'type':'response','id':r['id'],'command':command,'success':True,'data':{'disposition':'queued'}})
    (root/'preflight-ack').touch()
    while not (root/'release-native-end').exists(): time.sleep(.005)
    emit({'type':'agent_settled'}); (root/'native-finished').touch(); continue
   elif mode in ('prompt-success-eof','prompt-unmatched-eof','prompt-eof') and name=='edit':
    if mode!='prompt-eof': emit({'type':'response','id':r['id'] if mode=='prompt-success-eof' else 'unrelated-id','command':command,'success':True,'data':{}})
    sys.exit(0)
   else:
    if name=='other':
     # The idle session accepts the prompt before its turn asks a question.
     emit({'type':'response','id':r['id'],'command':command,'success':True,'data':{'disposition':'started'}})
    emit({'type':'agent_start'})
    message={'id':'pi:synthetic:replacement:0','role':'user','content':text}
    history['messages'].append(message); root.joinpath(name+'-history.json').write_text(json.dumps(history))
    emit({'type':'message_start','message':message}); emit({'type':'message_end','message':message})
    if name=='other':
     emit({'type':'extension_ui_request','method':'confirm','id':'other-confirm','title':'Synthetic question'})
     continue
 elif command=='steer' and mode=='steer-reject':
  (root/'entered-steer').touch()
  while not (root/'release-steer').exists(): time.sleep(.005)
  emit({'type':'response','id':r['id'],'command':command,'success':False,'error':'synthetic steer rejection'}); continue
 elif command=='set_thinking_level':
  thinking=r.get('level',r.get('thinkingLevel','off'))
 elif command=='set_model':
  if live_model and r['modelId']=='beta':
   if mode=='live-model-reject':
    emit({'type':'response','id':r['id'],'command':command,'success':False,'error':'synthetic model rejection'}); continue
   if mode=='live-model-unconfirmed':
    emit({'type':'response','id':r['id'],'command':command,'success':True,'data':{'provider':provider,'id':model}}); continue
   if mode=='live-model-timeout': continue
  provider=r['provider']; model=r['modelId']; data={'provider':provider,'id':model}
  if mode=='live-model': data['reasoning']=model!='alpha'
  if name=='fork' and mode!='mcp-management':
   (root/'entered-fallback-model').touch()
   while not (root/'release-model').exists(): time.sleep(.005)
  if gate('model'):
   emit({'type':'response','id':r['id'],'command':command,'success':False,'error':'synthetic model rejection'}); continue
  if mode=='writer' and name=='edit':
   emit({'type':'response','id':r['id'],'command':command,'success':True,'data':data})
   (root/'entered-writer').touch()
   while not (root/'release').exists(): time.sleep(.005)
   continue
 elif command=='compact':
  emit({'type':'compaction_start'})
  if mode=='compact-disconnect':
   (root/'entered-compact').touch()
   while not (root/'release-compact').exists(): time.sleep(.005)
   sys.exit(0)
  compact_request=r; (root/'entered-compact').touch(); continue
 elif command=='set_session_name':
  if name=='fork':
   if (root/'hold-fork-name').exists(): threading.Thread(target=fork_name,args=(r,True),daemon=True).start()
   else: fork_name(r)
   continue
  (root/'name-written').write_text(r['name'])
 elif command=='get_state':
  data={'sessionFile':str(source),'sessionName':'Synthetic','model':{'provider':provider,'id':model}}
  if mode=='live-model': data['model']['reasoning']=model!='alpha'
 elif command=='get_messages': data={'messages':history['messages']}
 elif command=='extension_ui_response':
  if mode=='primary-controls' and name=='edit':
   assert r['id']=='primary-confirm'
   if r.get('cancelled') is True:
    (root/'primary-question-cancelled').touch()
   else:
    assert r['confirmed'] is True
    (root/'primary-answered').touch()
  (root/(name+'-replied')).touch(); continue
 elif command=='clear_queue':
  if mode=='primary-controls' and name=='edit':
   primary_clear=r; (root/'primary-clear-read').touch(); continue
 elif command=='abort':
  if mode=='writer' and name=='edit':
   (root/'writer-abort-read').touch(); sys.exit(0)
  if mode=='primary-controls' and name=='edit':
   primary_abort=r; (root/'primary-abort-read').touch(); continue
  (root/(name+'-cancelled')).touch(); emit({'type':'agent_settled','aborted':True})
 emit({'type':'response','id':r['id'],'command':command,'success':True,'data':data})

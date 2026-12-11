/* DTD parsing emits owned Rust DOM data. Entity references remain explicit
 * nodes; libxml2 owns temporary declarations and enforces expansion limits. */
#include <libxml/valid.h>
#include <libxml/SAX2.h>
typedef int (*cx_emit_fn)(void *,int,int,const char *,const char *,const char *,const char *,const char *,int);
typedef struct cx_decl {
    struct cx_decl *next;
    int kind,type,parsed;
    xmlChar *name,*content,*public_id,*system_id,*notation;
    xmlNodePtr children;
} cx_decl;
typedef struct {cx_run *run;cx_emit_fn emit;void *user;int error,resolve;xmlDocPtr expanded;
    cx_decl *first,*last;int capture;} cx_dtd_state;
static void cx_decl_add(void *ctx,int kind,const xmlChar *name,int type,
        const xmlChar *public_id,const xmlChar *system_id,const xmlChar *content,const xmlChar *notation) {
    xmlParserCtxtPtr p=ctx;cx_dtd_state *s=p->_private;cx_decl *d;
    if(!s || !s->capture)return;
    if(xmlValidateNCName(name,0)!=0){s->error=XML_NS_ERR_COLON;xmlStopParser(p);return;}
    d=xmlMalloc(sizeof(*d));if(!d){s->error=XML_ERR_NO_MEMORY;xmlStopParser(p);return;}
    memset(d,0,sizeof(*d));d->kind=kind;d->type=type;
    d->name=xmlStrdup(name);d->content=xmlStrdup(content);d->public_id=xmlStrdup(public_id);
    d->system_id=xmlStrdup(system_id);d->notation=xmlStrdup(notation);
    if(s->last)s->last->next=d;else s->first=d;s->last=d;
    if(!d->name || (content&&!d->content) || (public_id&&!d->public_id)
        || (system_id&&!d->system_id) || (notation&&!d->notation)){s->error=XML_ERR_NO_MEMORY;xmlStopParser(p);}
}
static void cx_entity_decl(void *ctx,const xmlChar *name,int type,const xmlChar *pub,const xmlChar *sys,xmlChar *content) {
    if(type==XML_INTERNAL_GENERAL_ENTITY || type==XML_EXTERNAL_GENERAL_PARSED_ENTITY)
        cx_decl_add(ctx,6,name,type,pub,sys,content,NULL);
    xmlSAX2EntityDecl(ctx,name,type,pub,sys,content);
}
static void cx_notation_decl(void *ctx,const xmlChar *name,const xmlChar *pub,const xmlChar *sys) {
    cx_decl_add(ctx,12,name,0,pub,sys,NULL,NULL);xmlSAX2NotationDecl(ctx,name,pub,sys);
}
static void cx_unparsed_decl(void *ctx,const xmlChar *name,const xmlChar *pub,const xmlChar *sys,const xmlChar *notation) {
    cx_decl_add(ctx,6,name,XML_EXTERNAL_GENERAL_UNPARSED_ENTITY,pub,sys,NULL,notation);
    xmlSAX2UnparsedEntityDecl(ctx,name,pub,sys,notation);
}
static void cx_decls_free(cx_decl *d) {
    while(d){cx_decl *next=d->next;xmlFree(d->name);xmlFree(d->content);xmlFree(d->public_id);
        xmlFree(d->system_id);xmlFree(d->notation);xmlFreeNodeList(d->children);xmlFree(d);d=next;}
}
static void cx_dtd_error(void *user,const xmlError *e) {
    cx_dtd_state *s=user;
    if(e && e->level>=XML_ERR_ERROR && !s->error)s->error=e->code;
    xml_error(s->run,e);
}
static xmlParserErrors cx_dtd_resource(void *user,const char *url,const char *id,
        xmlResourceType type,xmlParserInputFlags flags,xmlParserInputPtr *out) {
    cx_dtd_state *s=user;char *text;
    (void)id;(void)type;*out=NULL;
    if(!s->resolve)return XML_IO_LOAD_ERROR;
    if(!s->run->load || s->run->cancelled(s->run->user))return XML_IO_LOAD_ERROR;
    text=s->run->load(s->run->user,url,3);if(!text)return XML_IO_LOAD_ERROR;
    *out=xmlNewInputFromMemory(url,text,strlen(text),flags & ~XML_INPUT_BUF_STATIC);
    s->run->free_text(text);return *out?XML_ERR_OK:XML_ERR_NO_MEMORY;
}
typedef struct {cx_dtd_state *state;xmlNodePtr node;int depth,ok;} cx_defaults;
static int cx_dtd_walk(cx_dtd_state *,xmlNodePtr,int);
static int cx_decl_attr(cx_dtd_state *s,int depth,const char *name,const xmlChar *value) {
    return !value || s->emit(s->user,2,depth,name,"","",(const char *)value,(const char *)value,1);
}
static int cx_decls_walk(cx_dtd_state *s,xmlDtdPtr dt,int depth) {
    cx_decl *d;
    if(!cx_decl_attr(s,depth,"PUBLIC",dt->ExternalID) || !cx_decl_attr(s,depth,"SYSTEM",dt->SystemID))return 0;
    for(d=s->first;d;d=d->next) {
        if(s->run->cancelled(s->run->user))return 0;
        if(!s->emit(s->user,d->kind,depth,(const char *)d->name,"","","","",d->parsed))return 0;
        if(!cx_decl_attr(s,depth+1,"PUBLIC",d->public_id) || !cx_decl_attr(s,depth+1,"SYSTEM",d->system_id)
            || !cx_decl_attr(s,depth+1,"NDATA",d->notation))return 0;
        if(d->children && !cx_dtd_walk(s,d->children,depth+1))return 0;
    }
    return 1;
}
static void cx_default_attr(void *payload,void *user,const xmlChar *name) {
    xmlAttributePtr a=payload;cx_defaults *d=user;
    xmlNodePtr parts;xmlChar *value;int kind=2;
    (void)name;
    xmlAttrPtr explicit_attr;
    if(!d->ok || !a->defaultValue || !xmlStrEqual(a->elem,d->node->name))return;
    for(explicit_attr=d->node->properties;explicit_attr;explicit_attr=explicit_attr->next)if(xmlStrEqual(explicit_attr->name,a->name)){kind=19;break;}
    parts=xmlStringGetNodeList(d->node->doc,a->defaultValue);
    value=xmlNodeListGetString(d->node->doc,parts,1);
    d->ok=d->state->emit(d->state->user,kind,d->depth,(const char *)a->name,(const char *)a->prefix,"",value?(const char *)value:"",NULL,0);
    xmlFree(value);xmlFreeNodeList(parts);
}
static int cx_dtd_walk(cx_dtd_state *s,xmlNodePtr first,int depth) {
    xmlNodePtr n;
    if(depth>512)return 0;
    for(n=first;n;n=n->next) {
        xmlChar *text=NULL,*raw=NULL;const char *ns="",*prefix="";int kind=n->type,ok;
        if(s->run->cancelled(s->run->user))return 0;
        if(kind==XML_DTD_NODE)kind=10;
        if(kind==XML_ELEMENT_NODE || kind==XML_ATTRIBUTE_NODE) {
            if(n->ns){ns=(const char *)n->ns->href;prefix=(const char *)n->ns->prefix;}
        }
        if(kind==3 || kind==4 || kind==7 || kind==8)text=xmlNodeGetContent(n);
        if(kind==2){text=xmlNodeGetContent(n);raw=xmlNodeListGetString(n->doc,n->children,0);}
        ok=s->emit(s->user,kind,depth,(const char *)n->name,prefix,ns,(const char *)text,(const char *)raw,1);
        xmlFree(text);xmlFree(raw);if(!ok)return 0;
        if(kind==1) {
            xmlAttrPtr a;xmlNsPtr p;cx_defaults d={s,n,depth+1,1};
            for(p=n->nsDef;p;p=p->next)if(!s->emit(s->user,18,depth+1,(const char *)p->prefix,"","",(const char *)p->href,NULL,1))return 0;
            for(a=n->properties;a;a=a->next) {
                text=xmlNodeGetContent((xmlNodePtr)a);raw=xmlNodeListGetString(n->doc,a->children,0);
                ok=s->emit(s->user,2,depth+1,(const char *)a->name,a->ns?(const char *)a->ns->prefix:"",a->ns?(const char *)a->ns->href:"",(const char *)text,(const char *)raw,1);
                xmlFree(text);xmlFree(raw);if(!ok)return 0;
            }
            if(n->doc->intSubset && n->doc->intSubset->attributes)xmlHashScan(n->doc->intSubset->attributes,cx_default_attr,&d);
            if(n->doc->extSubset && n->doc->extSubset->attributes)xmlHashScan(n->doc->extSubset->attributes,cx_default_attr,&d);
            if(!d.ok || !cx_dtd_walk(s,n->children,depth+1))return 0;
        }else if(kind==10) {
            if(!cx_decls_walk(s,(xmlDtdPtr)n,depth+1))return 0;
        }else if(kind==5) {
            cx_decl *d;
            xmlEntityPtr e=xmlGetDocEntity(s->expanded?s->expanded:n->doc,n->name);
            if(!e){s->error=XML_ERR_UNDECLARED_ENTITY;return 0;}
            for(d=s->first;d;d=d->next)if(d->kind==6 && xmlStrEqual(d->name,n->name))break;
            if(d && !d->parsed)continue;
            if(e && e->children && !cx_dtd_walk(s,e->children,depth+1))return 0;
        }
    }
    return 1;
}
static int cx_decls_parse(cx_dtd_state *s,xmlDocPtr doc) {
    cx_decl *d,**items;size_t count=0,i;int blocked=0;
    for(d=s->first;d;d=d->next)count++;
    if(!count)return 1;
    items=xmlMalloc(count*sizeof(*items));if(!items){s->error=XML_ERR_NO_MEMORY;return 0;}
    for(d=s->first,i=0;d;d=d->next)items[i++]=d;
    /* MSXML prepares declarations in reverse order. An unresolved parsed
     * external entity leaves earlier declarations unparsed as well. */
    for(i=count;i>0;i--) {
        xmlParserCtxtPtr p;xmlParserInputPtr input;d=items[i-1];
        if(s->run->cancelled(s->run->user)){xmlFree(items);return 0;}
        if(d->kind==12 || blocked)continue;
        if(d->type==XML_EXTERNAL_GENERAL_UNPARSED_ENTITY){d->parsed=1;continue;}
        if(d->type==XML_EXTERNAL_GENERAL_PARSED_ENTITY && !s->resolve) {
            blocked=1;continue;
        }
        if(d->type==XML_EXTERNAL_GENERAL_PARSED_ENTITY) {
            xmlEntityPtr e=xmlGetDocEntity(s->expanded?s->expanded:doc,d->name);
            if(e && e->children){d->children=xmlDocCopyNodeList(doc,e->children);d->parsed=1;continue;}
        }
        if(d->type==XML_INTERNAL_GENERAL_ENTITY && (!d->content || !*d->content)){d->parsed=1;continue;}
        p=xmlNewParserCtxt();if(!p){s->error=XML_ERR_NO_MEMORY;xmlFree(items);return 0;}
        xmlCtxtSetErrorHandler(p,cx_dtd_error,s);xmlCtxtSetResourceLoader(p,cx_dtd_resource,s);
        xmlCtxtUseOptions(p,XML_PARSE_NONET);
        if(d->type==XML_EXTERNAL_GENERAL_PARSED_ENTITY) {
            xmlEntityPtr e=xmlGetDocEntity(doc,d->name);
            input=NULL;
            cx_dtd_resource(s,(const char *)(e && e->URI?e->URI:d->system_id),NULL,XML_RESOURCE_GENERAL_ENTITY,0,&input);
        }else input=xmlNewInputFromMemory((const char *)doc->URL,(const char *)d->content,xmlStrlen(d->content),0);
        if(!input){xmlFreeParserCtxt(p);s->error=XML_ERR_NO_MEMORY;xmlFree(items);return 0;}
        d->children=xmlCtxtParseContent(p,input,xmlDocGetRootElement(doc),d->type==XML_EXTERNAL_GENERAL_PARSED_ENTITY);
        d->parsed=p->wellFormed;
        xmlFreeParserCtxt(p);
        if(!d->parsed){xmlFree(items);return 0;}
    }
    xmlFree(items);return 1;
}
int cx_dtd_parse(const char *text,const char *base,int validate,int resolve,cx_run *run,cx_emit_fn emit,void *user) {
    xmlParserCtxtPtr p;xmlDocPtr doc;cx_dtd_state s={run,emit,user,0,resolve,NULL,NULL,NULL,1};
    int options=XML_PARSE_NONET,ok;
    size_t length=strlen(text);
    if(length>128*1024*1024)return XML_ERR_RESOURCE_LIMIT;
    p=xmlNewParserCtxt();if(!p)return XML_ERR_NO_MEMORY;
    p->_private=&s;p->sax->entityDecl=cx_entity_decl;p->sax->notationDecl=cx_notation_decl;p->sax->unparsedEntityDecl=cx_unparsed_decl;
    xmlCtxtSetErrorHandler(p,cx_dtd_error,&s);xmlCtxtSetResourceLoader(p,cx_dtd_resource,&s);
    if(resolve)options|=XML_PARSE_DTDLOAD;
    if(validate)options|=XML_PARSE_DTDVALID;
    doc=xmlCtxtReadMemory(p,text,(int)length,base&&*base?base:NULL,"UTF-8",options);
    ok=doc && p->wellFormed && !s.error && (!validate || p->valid);
    s.capture=0;
    if(ok && resolve){
        s.expanded=xmlCtxtReadMemory(p,text,(int)length,base&&*base?base:NULL,"UTF-8",options|XML_PARSE_NOENT);
        ok=s.expanded && p->wellFormed && (!validate || p->valid);
    }
    if(ok && emit)ok=cx_decls_parse(&s,doc) && cx_dtd_walk(&s,doc->children,1);
    cx_decls_free(s.first);xmlFreeParserCtxt(p);xmlFreeDoc(doc);xmlFreeDoc(s.expanded);
    return ok?0:(s.error?s.error:XML_ERR_INTERNAL_ERROR);
}

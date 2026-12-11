/* DTD parsing emits owned Rust DOM data. Entity references remain explicit
 * nodes; libxml2 owns temporary declarations and enforces expansion limits. */
#include <libxml/valid.h>
typedef int (*cx_emit_fn)(void *,int,int,const char *,const char *,const char *,const char *,const char *,int);
typedef struct {cx_run *run;cx_emit_fn emit;void *user;int error,resolve;xmlDocPtr expanded;} cx_dtd_state;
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
        }else if(kind==5) {
            xmlEntityPtr e=xmlGetDocEntity(s->expanded?s->expanded:n->doc,n->name);
            if(e && e->children && !cx_dtd_walk(s,e->children,depth+1))return 0;
        }
    }
    return 1;
}
int cx_dtd_parse(const char *text,const char *base,int validate,int resolve,cx_run *run,cx_emit_fn emit,void *user) {
    xmlParserCtxtPtr p;xmlDocPtr doc;cx_dtd_state s={run,emit,user,0,resolve,NULL};
    int options=XML_PARSE_NONET,ok;
    size_t length=strlen(text);
    if(length>128*1024*1024)return XML_ERR_RESOURCE_LIMIT;
    p=xmlNewParserCtxt();if(!p)return XML_ERR_NO_MEMORY;
    xmlCtxtSetErrorHandler(p,cx_dtd_error,&s);xmlCtxtSetResourceLoader(p,cx_dtd_resource,&s);
    if(resolve)options|=XML_PARSE_DTDLOAD;
    if(validate)options|=XML_PARSE_DTDVALID;
    doc=xmlCtxtReadMemory(p,text,(int)length,base&&*base?base:NULL,"UTF-8",options);
    ok=doc && p->wellFormed && (!validate || p->valid);
    if(ok && resolve){
        s.expanded=xmlCtxtReadMemory(p,text,(int)length,base&&*base?base:NULL,"UTF-8",options|XML_PARSE_NOENT);
        ok=s.expanded && p->wellFormed && (!validate || p->valid);
    }
    if(ok && emit)ok=cx_dtd_walk(&s,doc->children,1);
    xmlFreeParserCtxt(p);xmlFreeDoc(doc);xmlFreeDoc(s.expanded);
    return ok?0:(s.error?s.error:XML_ERR_INTERNAL_ERROR);
}

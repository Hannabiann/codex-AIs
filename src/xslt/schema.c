/* XSD 1.0 uses libxml2's complete datatype/facet/content-model validator.
 * Every parser and error handler is local. No process-global file loader. */
#include <libxml/xmlschemas.h>
#include <libxml/xmlschemastypes.h>
typedef struct { const char *url, *text; } cx_schema_resource;
typedef struct { char error[8192]; const cx_schema_resource *resources; int count; } cx_schema_context;
/* xmlSchemaNewDocParserCtxt borrows its document. Compiled types retain
 * pointers into that tree, so keep it until after xmlSchemaFree. */
typedef struct { xmlSchemaPtr schema; xmlDocPtr source; } cx_compiled_schema;
static void schema_error(void *opaque, const xmlError *e) {
    cx_schema_context *c=opaque;size_t n;
    if(!c||!e||!e->message)return;
    n=strlen(c->error);if(n+1<sizeof(c->error))snprintf(c->error+n,sizeof(c->error)-n,"%s",e->message);
}
static xmlParserErrors schema_resource(void *opaque,const char *url,const char *id,
        xmlResourceType type,xmlParserInputFlags flags,xmlParserInputPtr *out) {
    cx_schema_context *c=opaque;int i;(void)id;(void)type;
    *out=NULL;
    for(i=0;i<c->count;i++)if(url && strcmp(url,c->resources[i].url)==0) {
        *out=xmlNewInputFromMemory(url,c->resources[i].text,strlen(c->resources[i].text),flags);
        return *out?XML_ERR_OK:XML_ERR_NO_MEMORY;
    }
    return XML_IO_LOAD_ERROR;
}
static xmlDocPtr schema_document(const char *text,cx_schema_context *c) {
    xmlParserCtxtPtr p=xmlNewParserCtxt();xmlDocPtr doc;
    if(!p||strlen(text)>128*1024*1024){xmlFreeParserCtxt(p);return NULL;}
    xmlCtxtSetErrorHandler(p,schema_error,c);xmlCtxtSetResourceLoader(p,resource_denied,NULL);
    doc=xmlCtxtReadMemory(p,text,(int)strlen(text),NULL,"UTF-8",XML_PARSE_NONET);xmlFreeParserCtxt(p);
    if(doc && (doc->intSubset||doc->extSubset)){xmlFreeDoc(doc);return NULL;}
    return doc;
}
void *cx_schema_compile(const char *source,cx_schema_context *c) {
    xmlDocPtr doc;xmlSchemaParserCtxtPtr p;xmlSchemaPtr schema=NULL;
    cx_compiled_schema *owner;
    xmlInitParser();c->error[0]=0;doc=schema_document(source,c);if(!doc)return NULL;
    /* xs:NOTATION is abstract in the XML Schema datatype library: instance
     * declarations must use a restriction with an enumeration. */
    {xmlNodePtr n=xmlDocGetRootElement(doc);while(n){
        if(n->type==XML_ELEMENT_NODE){xmlChar *name=xmlGetProp(n,BAD_CAST "type");
            if(name){xmlChar *colon=xmlStrchr(name,':')?(xmlChar*)xmlStrchr(name,':'):NULL;
                const xmlChar *local=colon?colon+1:name;xmlNsPtr ns=NULL;
                if(colon){*colon=0;ns=xmlSearchNs(doc,n,name);}else ns=xmlSearchNs(doc,n,NULL);
                if(xmlStrEqual(local,BAD_CAST "NOTATION")&&ns&&xmlStrEqual(ns->href,BAD_CAST "http://www.w3.org/2001/XMLSchema")){
                    xmlFree(name);xmlFreeDoc(doc);snprintf(c->error,sizeof(c->error),"NOTATION requires an enumerated restriction");return NULL;}
                xmlFree(name);}}
        if(n->children){n=n->children;continue;}
        while(n&&!n->next)n=n->parent;
        if(n)n=n->next;
    }}
    p=xmlSchemaNewDocParserCtxt(doc);
    if(p){xmlSchemaSetParserStructuredErrors(p,schema_error,c);xmlSchemaSetResourceLoader(p,schema_resource,c);
        schema=xmlSchemaParse(p);xmlSchemaFreeParserCtxt(p);}
    if(!schema){xmlFreeDoc(doc);return NULL;}
    owner=xmlMalloc(sizeof(*owner));
    if(!owner){xmlSchemaFree(schema);xmlFreeDoc(doc);return NULL;}
    owner->schema=schema;owner->source=doc;return owner;
}
void cx_schema_free(void *schema) {
    cx_compiled_schema *owner=schema;if(!owner)return;
    xmlSchemaFree(owner->schema);xmlFreeDoc(owner->source);xmlFree(owner);
}
int cx_schema_simple(const char *type,const char *value) {
    xmlSchemaTypePtr t=xmlSchemaGetPredefinedType(BAD_CAST type,BAD_CAST "http://www.w3.org/2001/XMLSchema");
    return t?xmlSchemaValidatePredefinedType(t,BAD_CAST value,NULL):-1;
}
typedef struct cx_schema_ref {struct cx_schema_ref *next;xmlChar *value;int id;xmlNodePtr node;} cx_schema_ref;
typedef struct {cx_schema_ref *refs;int error;} cx_schema_refs;
static void schema_typed(void *opaque,xmlNode *node,void *definition,const xmlChar *value) {
    cx_schema_refs *refs=opaque;xmlSchemaTypePtr type=definition;int kind=0,depth=0;
    xmlChar *owned=NULL,*part,*end;cx_schema_ref *r;
    if(!node||!type)return;
    if(type->contentTypeDef)type=type->contentTypeDef;
    while(type && depth++<128) {
        if(type->builtInType==XML_SCHEMAS_ID||type->builtInType==XML_SCHEMAS_IDREF||type->builtInType==XML_SCHEMAS_IDREFS||type->builtInType==XML_SCHEMAS_NMTOKENS){kind=type->builtInType;break;}
        type=type->baseType;
    }
    if(!kind)return;
    owned=value?xmlStrdup(value):xmlNodeGetContent(node);if(!owned){refs->error=1;return;}
    part=owned;
    while(*part==' '||*part=='\t'||*part=='\r'||*part=='\n')part++;
    if(!*part)refs->error=1;
    if(kind==XML_SCHEMAS_NMTOKENS){xmlFree(owned);return;}
    while(*part){while(*part==' '||*part=='\t'||*part=='\r'||*part=='\n')part++;if(!*part)break;
        end=part;while(*end&&*end!=' '&&*end!='\t'&&*end!='\r'&&*end!='\n')end++;
        r=xmlMalloc(sizeof(*r));if(!r){refs->error=1;break;}
        r->value=xmlStrndup(part,(int)(end-part));r->id=kind==XML_SCHEMAS_ID;r->node=node;r->next=refs->refs;refs->refs=r;
        if(!r->value){refs->error=1;break;}part=end;
    }
    xmlFree(owned);
}
static int schema_refs_check(cx_schema_refs *refs) {
    cx_schema_ref *r;int result=refs->error;xmlHashTablePtr ids=xmlHashCreate(0);
    if(!ids)return 1;
    for(r=refs->refs;r&&!result;r=r->next)if(r->id&&xmlHashAddEntry(ids,r->value,(void*)1)!=0)result=1;
    for(r=refs->refs;r&&!result;r=r->next)if(!r->id&&!xmlHashLookup(ids,r->value))result=1;
    xmlHashFree(ids,NULL);return result;
}
/* xmlNodeGetContent already expanded the entities. Keep the decoded value
 * literal when serializing validation results back to the KS DOM. */
static int schema_entry(xmlNodePtr output, const char *number, xmlAttrPtr attr, int is_id) {
    xmlChar *value = is_id ? NULL : xmlNodeGetContent((xmlNodePtr)attr);
    xmlNodePtr entry;
    if (!is_id && !value) return -1;
    entry = xmlNewTextChild(output, NULL, BAD_CAST (is_id ? "type" : "attribute"),
                            is_id ? BAD_CAST "id" : value);
    xmlFree(value);
    if (!entry || !xmlNewProp(entry, BAD_CAST "element", BAD_CAST number)) return -1;
    if (!attr) return 0;
    if (!xmlNewProp(entry, BAD_CAST "name", attr->name)) return -1;
    if (attr->ns) {
        if (!xmlNewProp(entry, BAD_CAST "namespace", attr->ns->href)) return -1;
        if (!is_id && attr->ns->prefix && !xmlNewProp(entry, BAD_CAST "prefix", attr->ns->prefix)) return -1;
    }
    return 0;
}
static int schema_defaults(xmlNodePtr node, xmlNodePtr output, int *ordinal) {
    for (; node; node = node->next) {
        char number[32];
        xmlAttrPtr a;
        if (node->type != XML_ELEMENT_NODE) continue;
        if (output) {
            snprintf(number, sizeof(number), "%d", (*ordinal)++);
            if (node->_private == (void*)2 && schema_entry(output, number, NULL, 1)) return -1;
        }
        for (a = node->properties; a; a = a->next) {
            if (!output) a->_private = (void*)1;
            else if (a->_private != (void*)1 &&
                     schema_entry(output, number, a, a->_private == (void*)2)) return -1;
        }
        if (schema_defaults(node->children, output, ordinal)) return -1;
    }
    return 0;
}
int cx_schema_validate(void *schema,const char *source,cx_schema_context *c,xmlChar **defaults,int *length) {
    xmlDocPtr doc;xmlSchemaValidCtxtPtr v;int result=-1;
    cx_schema_refs refs={0};xmlDocPtr metadata;xmlNodePtr root;int ordinal=0;
    *defaults=NULL;*length=0;
    c->error[0]=0;doc=schema_document(source,c);if(!doc)return -1;
    schema_defaults(xmlDocGetRootElement(doc),NULL,&ordinal);
    v=xmlSchemaNewValidCtxt(((cx_compiled_schema*)schema)->schema);
    if(v){xmlSchemaSetValidStructuredErrors(v,schema_error,c);xmlSchemaSetValidTypeObserver(v,schema_typed,&refs);
        xmlSchemaSetValidOptions(v,XML_SCHEMA_VAL_VC_I_CREATE);
        result=xmlSchemaValidateDoc(v,doc);xmlSchemaFreeValidCtxt(v);}
    if(schema_refs_check(&refs)&&result==0){result=1;snprintf(c->error,sizeof(c->error),"Duplicate ID or unresolved IDREF");}
    if(result==0){cx_schema_ref *r;for(r=refs.refs;r;r=r->next)if(r->id)r->node->_private=(void*)2;
        metadata=xmlNewDoc(BAD_CAST "1.0");root=xmlNewNode(NULL,BAD_CAST "defaults");
        if(metadata&&root){
            xmlDocSetRootElement(metadata,root);
            if(!schema_defaults(xmlDocGetRootElement(doc),root,&ordinal))
                xmlDocDumpMemoryEnc(metadata,defaults,length,"UTF-8");
            if(!*defaults || *length <= 0){
                xmlFree(*defaults);*defaults=NULL;*length=0;
                snprintf(c->error,sizeof(c->error),"Cannot serialize XML schema validation results");
                result=-1;
            }
        }
        else{xmlFreeNode(root);result=-1;}xmlFreeDoc(metadata);}
    while(refs.refs){cx_schema_ref *r=refs.refs;refs.refs=r->next;xmlFree(r->value);xmlFree(r);}
    xmlFreeDoc(doc);return result;
}

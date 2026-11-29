// Own numeric programs compiled and executed by kodweb 5.3.2.120.
// 164 expression and mutation scenarios; no court data or vendor sources.
const NUMBER_CASES: &[Case] = &[
    (r#####"typed_literal"#####, r#####"try{var v=(9);Output().PrintS("0=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("0=ERR\n");}
try{var v=(9.0);Output().PrintS("1=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("1=ERR\n");}
try{var v=(9.);Output().PrintS("2=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("2=ERR\n");}
try{var v=(9e0);Output().PrintS("3=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("3=ERR\n");}
try{var v=(07);Output().PrintS("4=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("4=ERR\n");}
try{var v=(010);Output().PrintS("5=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("5=ERR\n");}
try{var v=(2147483647);Output().PrintS("6=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("6=ERR\n");}
try{var v=(2147483648);Output().PrintS("7=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("7=ERR\n");}
try{var v=(4294967295);Output().PrintS("8=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("8=ERR\n");}
try{var v=(4294967296);Output().PrintS("9=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("9=ERR\n");}
try{var v=(-2147483648);Output().PrintS("10=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("10=ERR\n");}
try{var v=(-2147483649);Output().PrintS("11=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("11=ERR\n");}
try{var v=(0xffffffff);Output().PrintS("12=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("12=ERR\n");}
"#####, r#####"0=9;number;4
1=9;number;4.5
2=9;number;4.5
3=9;number;4.5
4=7;number;3
5=8;number;4
6=2147483647;number;1073741823
7=2147483648;number;1073741824
8=4294967295;number;2147483647
9=4294967296;number;2147483648
10=-2147483648;number;-1073741824
11=-2147483649;number;-1073741824
12=4294967295;number;2147483647
"#####, include_bytes!("testdata/ks53/typed_literal.ksbc")),
    (r#####"typed_arithmetic"#####, r#####"try{var v=(9/2);Output().PrintS("0=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("0=ERR\n");}
try{var v=(-9/2);Output().PrintS("1=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("1=ERR\n");}
try{var v=(9.0/2);Output().PrintS("2=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("2=ERR\n");}
try{var v=(9/2.0);Output().PrintS("3=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("3=ERR\n");}
try{var v=(9e0/2);Output().PrintS("4=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("4=ERR\n");}
try{var v=(9+2.0);Output().PrintS("5=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("5=ERR\n");}
try{var v=(9.0-2);Output().PrintS("6=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("6=ERR\n");}
try{var v=(9.0*1);Output().PrintS("7=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("7=ERR\n");}
try{var v=(9.0%2);Output().PrintS("8=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("8=ERR\n");}
try{var v=(-9%2);Output().PrintS("9=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("9=ERR\n");}
try{var v=(2147483647+1);Output().PrintS("10=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("10=ERR\n");}
try{var v=(-2147483648-1);Output().PrintS("11=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("11=ERR\n");}
try{var v=(2147483647*2);Output().PrintS("12=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("12=ERR\n");}
try{var v=(-(-2147483648));Output().PrintS("13=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("13=ERR\n");}
try{var v=((0xffffffff>>>0));Output().PrintS("14=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("14=ERR\n");}
try{var v=((0xffffffff>>>1));Output().PrintS("15=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("15=ERR\n");}
try{var v=(1<<31);Output().PrintS("16=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("16=ERR\n");}
"#####, r#####"0=4;number;2
1=-4;number;-2
2=4.5;number;2.25
3=4.5;number;2.25
4=4.5;number;2.25
5=11;number;5.5
6=7;number;3.5
7=9;number;4.5
8=ERR
9=-1;number;0
10=2147483648;number;1073741824
11=-2147483649;number;-1073741824
12=4294967294;number;2147483647
13=2147483648;number;1073741824
14=4294967295;number;2147483647
15=2147483647;number;1073741823
16=2147483648;number;1073741824
"#####, include_bytes!("testdata/ks53/typed_arithmetic.ksbc")),
    (r#####"typed_conversion"#####, r#####"try{var v=(Number(9));Output().PrintS("0=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("0=ERR\n");}
try{var v=(Number(9.0));Output().PrintS("1=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("1=ERR\n");}
try{var v=(Number("9"));Output().PrintS("2=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("2=ERR\n");}
try{var v=(Number("9.0"));Output().PrintS("3=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("3=ERR\n");}
try{var v=(Number("9.5"));Output().PrintS("4=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("4=ERR\n");}
try{var v=(Number("abc"));Output().PrintS("5=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("5=ERR\n");}
try{var v=(Number(""));Output().PrintS("6=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("6=ERR\n");}
try{var v=(Number(true));Output().PrintS("7=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("7=ERR\n");}
try{var v=(parseInt("9"));Output().PrintS("8=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("8=ERR\n");}
try{var v=(parseInt("9.5"));Output().PrintS("9=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("9=ERR\n");}
try{var v=(parseInt("2147483648"));Output().PrintS("10=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("10=ERR\n");}
try{var v=(parseInt("4294967296"));Output().PrintS("11=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("11=ERR\n");}
try{var v=(parseInt("-2147483649"));Output().PrintS("12=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("12=ERR\n");}
try{var v=(parseFloat("9"));Output().PrintS("13=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("13=ERR\n");}
try{var v=(parseFloat("9.0"));Output().PrintS("14=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("14=ERR\n");}
try{var v=(parseFloat("9.5"));Output().PrintS("15=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("15=ERR\n");}
try{var v=(Number("9"));Output().PrintS("16=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("16=ERR\n");}
try{var v=(-"9");Output().PrintS("17=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("17=ERR\n");}
try{var v=(Number(true));Output().PrintS("18=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("18=ERR\n");}
try{var v=(-true);Output().PrintS("19=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("19=ERR\n");}
"#####, r#####"0=ERR
1=ERR
2=ERR
3=ERR
4=ERR
5=ERR
6=ERR
7=ERR
8=9;number;4
9=9;number;4
10=2147483648;number;1073741824
11=4294967296;number;2147483648
12=-2147483649;number;-1073741824
13=9;number;4
14=9;number;4.5
15=9.5;number;4.75
16=ERR
17=ERR
18=ERR
19=ERR
"#####, include_bytes!("testdata/ks53/typed_conversion.ksbc")),
    (r#####"typed_math"#####, r#####"try{var v=(Math.floor(9.9));Output().PrintS("0=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("0=ERR\n");}
try{var v=(Math.ceil(8.1));Output().PrintS("1=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("1=ERR\n");}
try{var v=(Math.round(8.6));Output().PrintS("2=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("2=ERR\n");}
try{var v=(Math.abs(-9));Output().PrintS("3=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("3=ERR\n");}
try{var v=(Math.abs(-9.0));Output().PrintS("4=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("4=ERR\n");}
try{var v=(Math.min(9,11));Output().PrintS("5=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("5=ERR\n");}
try{var v=(Math.min(9.0,11));Output().PrintS("6=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("6=ERR\n");}
try{var v=(Math.min(9,11.0));Output().PrintS("7=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("7=ERR\n");}
try{var v=(Math.max(9,7.0));Output().PrintS("8=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("8=ERR\n");}
try{var v=(Math.sqrt(81));Output().PrintS("9=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("9=ERR\n");}
try{var v=(Math.pow(3,2));Output().PrintS("10=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("10=ERR\n");}
try{var v=(Math.floor(2147483648.0));Output().PrintS("11=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("11=ERR\n");}
try{var v=(Math.abs(-2147483648));Output().PrintS("12=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("12=ERR\n");}
"#####, r#####"0=9;number;4.5
1=9;number;4.5
2=9;number;4.5
3=9;number;4
4=9;number;4.5
5=9;number;4
6=9;number;4.5
7=9;number;4.5
8=9;number;4.5
9=9;number;4.5
10=9;number;4.5
11=2147483648;number;1073741824
12=2147483648;number;1073741824
"#####, include_bytes!("testdata/ks53/typed_math.ksbc")),
    (r#####"typed_mixed"#####, r#####"try{var v=(true/2);Output().PrintS("0=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("0=ERR\n");}
try{var v=(9/true);Output().PrintS("1=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("1=ERR\n");}
try{var v=(true+true);Output().PrintS("2=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("2=ERR\n");}
try{var v=(true*9);Output().PrintS("3=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("3=ERR\n");}
try{var v=(false*9);Output().PrintS("4=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("4=ERR\n");}
try{var v=("9"/2);Output().PrintS("5=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("5=ERR\n");}
try{var v=(9/"2");Output().PrintS("6=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("6=ERR\n");}
try{var v=("9.0"/2);Output().PrintS("7=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("7=ERR\n");}
try{var v=("9"-2);Output().PrintS("8=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("8=ERR\n");}
try{var v=("9.5"*2);Output().PrintS("9=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("9=ERR\n");}
try{var v=((9==9.0)?1:0);Output().PrintS("10=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("10=ERR\n");}
try{var v=((9===9.0)?1:0);Output().PrintS("11=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("11=ERR\n");}
try{var v=(typeof 9);Output().PrintS("12=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("12=ERR\n");}
try{var v=(typeof 9.0);Output().PrintS("13=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("13=ERR\n");}
"#####, r#####"0=ERR
1=ERR
2=TrueTrue;String;DIVERR
3=ERR
4=ERR
5=ERR
6=ERR
7=ERR
8=ERR
9=ERR
10=1;number;0
11=0;number;0
12=number;String;DIVERR
13=number;String;DIVERR
"#####, include_bytes!("testdata/ks53/typed_mixed.ksbc")),
    (r#####"typed_wide"#####, r#####"try{var v=(2147483647+2);Output().PrintS("0=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("0=ERR\n");}
try{var v=((2147483647+2)/2);Output().PrintS("1=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("1=ERR\n");}
try{var v=(4294967295+2);Output().PrintS("2=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("2=ERR\n");}
try{var v=(9223372036854775807);Output().PrintS("3=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("3=ERR\n");}
try{var v=(9223372036854775807+1);Output().PrintS("4=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("4=ERR\n");}
try{var v=(18446744073709551615);Output().PrintS("5=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("5=ERR\n");}
try{var v=(9007199254740993);Output().PrintS("6=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("6=ERR\n");}
try{var v=(9007199254740993+2);Output().PrintS("7=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("7=ERR\n");}
try{var v=(1<<32);Output().PrintS("8=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("8=ERR\n");}
try{var v=(1<<40);Output().PrintS("9=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("9=ERR\n");}
try{var v=(-5>>>2);Output().PrintS("10=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("10=ERR\n");}
try{var v=(-5>>>0);Output().PrintS("11=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("11=ERR\n");}
try{var v=(-2147483649>>>0);Output().PrintS("12=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("12=ERR\n");}
try{var v=(-2147483649>>>2);Output().PrintS("13=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("13=ERR\n");}
try{var v=(4294967295&3);Output().PrintS("14=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("14=ERR\n");}
try{var v=(4294967295|0);Output().PrintS("15=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("15=ERR\n");}
try{var v=(~4294967295);Output().PrintS("16=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("16=ERR\n");}
try{var v=(~0);Output().PrintS("17=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("17=ERR\n");}
try{var v=((2147483648-2147483647)===1?1:0);Output().PrintS("18=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("18=ERR\n");}
try{var v=((2147483647+1)===2147483648?1:0);Output().PrintS("19=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("19=ERR\n");}
"#####, r#####"0=2147483649;number;1073741824
1=1073741824;number;536870912
2=4294967297;number;2147483648
3=9223372036854775807;number;4611686018427387903
4=-9223372036854775808;number;-4611686018427387904
5=-1;number;0
6=9007199254740993;number;4503599627370496
7=9007199254740995;number;4503599627370497
8=4294967296;number;2147483648
9=1099511627776;number;549755813888
10=1073741822;number;536870911
11=4294967291;number;2147483645
12=2147483647;number;1073741823
13=536870911;number;268435455
14=3;number;1
15=4294967295;number;2147483647
16=-4294967296;number;-2147483648
17=-1;number;0
18=1;number;0
19=1;number;0
"#####, include_bytes!("testdata/ks53/typed_wide.ksbc")),
    (r#####"typed_division"#####, r#####"try{var v=(9/(-2));Output().PrintS("0=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("0=ERR\n");}
try{var v=((-9)/(-2));Output().PrintS("1=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("1=ERR\n");}
try{var v=((-9)/2);Output().PrintS("2=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("2=ERR\n");}
try{var v=(9/0);Output().PrintS("3=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("3=ERR\n");}
try{var v=(0/0);Output().PrintS("4=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("4=ERR\n");}
try{var v=(9.0/0);Output().PrintS("5=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("5=ERR\n");}
try{var v=(9/0.0);Output().PrintS("6=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("6=ERR\n");}
try{var v=(9.0%2.0);Output().PrintS("7=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("7=ERR\n");}
try{var v=(9%(-2));Output().PrintS("8=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("8=ERR\n");}
try{var v=(-9%(-2));Output().PrintS("9=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("9=ERR\n");}
try{var v=(9%0);Output().PrintS("10=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("10=ERR\n");}
try{var v=(9.0/(-2.0));Output().PrintS("11=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("11=ERR\n");}
try{var v=(9/(-2.0));Output().PrintS("12=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("12=ERR\n");}
try{var v=(0/2);Output().PrintS("13=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("13=ERR\n");}
try{var v=(parseInt("-9")/2);Output().PrintS("14=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("14=ERR\n");}
try{var v=(parseFloat("-9")/2);Output().PrintS("15=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("15=ERR\n");}
try{var v=(parseFloat("9e0"));Output().PrintS("16=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("16=ERR\n");}
try{var v=(parseFloat("9abc"));Output().PrintS("17=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("17=ERR\n");}
try{var v=(parseFloat("abc"));Output().PrintS("18=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("18=ERR\n");}
"#####, r#####"0=-4;number;-2
1=4;number;2
2=-4;number;-2
3=ERR
4=ERR
5=ERR
6=ERR
7=ERR
8=1;number;0
9=-1;number;0
10=ERR
11=-4.5;number;-2.25
12=-4.5;number;-2.25
13=0;number;0
14=-4;number;-2
15=0;number;0
16=9;number;4.5
17=9;number;4
18=0;number;0
"#####, include_bytes!("testdata/ks53/typed_division.ksbc")),
    (r#####"typed_convert2"#####, r#####"try{var v=(new Number(9));Output().PrintS("0=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("0=ERR\n");}
try{var v=(new Number(9.0));Output().PrintS("1=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("1=ERR\n");}
try{var v=(parseInt(9.5));Output().PrintS("2=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("2=ERR\n");}
try{var v=(parseInt(true));Output().PrintS("3=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("3=ERR\n");}
try{var v=(parseInt("0x9"));Output().PrintS("4=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("4=ERR\n");}
try{var v=(parseInt("09"));Output().PrintS("5=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("5=ERR\n");}
try{var v=(parseInt("010"));Output().PrintS("6=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("6=ERR\n");}
try{var v=(parseInt("0xffffffff"));Output().PrintS("7=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("7=ERR\n");}
try{var v=(parseInt("9223372036854775808"));Output().PrintS("8=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("8=ERR\n");}
try{var v=(parseFloat("9e1"));Output().PrintS("9=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("9=ERR\n");}
try{var v=(parseFloat("9."));Output().PrintS("10=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("10=ERR\n");}
try{var v=(parseFloat("9.abc"));Output().PrintS("11=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("11=ERR\n");}
try{var v=(parseFloat("-9"));Output().PrintS("12=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("12=ERR\n");}
try{var v=(Math.abs(9));Output().PrintS("13=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("13=ERR\n");}
try{var v=(Math.floor(9));Output().PrintS("14=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("14=ERR\n");}
try{var v=(Math.round(-9.5));Output().PrintS("15=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("15=ERR\n");}
try{var v=(Math.round(-8.5));Output().PrintS("16=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("16=ERR\n");}
try{var v=(Math.ceil(9));Output().PrintS("17=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("17=ERR\n");}
try{var v=(Math.min(9));Output().PrintS("18=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("18=ERR\n");}
try{var v=(Math.max(9,7));Output().PrintS("19=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("19=ERR\n");}
"#####, r#####"0=9;number;4
1=9;number;4
2=9;number;4
3=0;number;0
4=9;number;4
5=9;number;4
6=8;number;4
7=4294967295;number;2147483647
8=-9223372036854775808;number;-4611686018427387904
9=90;number;45
10=9;number;4.5
11=9;number;4.5
12=0;number;0
13=9;number;4
14=9;number;4.5
15=-9;number;-4.5
16=-8;number;-4
17=9;number;4.5
18=ERR
19=9;number;4
"#####, include_bytes!("testdata/ks53/typed_convert2.ksbc")),
    (r#####"typed_hosts"#####, r#####"try{var v=("abcdefghi".length);Output().PrintS("0=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("0=ERR\n");}
try{var v=("abcdefghi".indexOf("i"));Output().PrintS("1=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("1=ERR\n");}
try{var v=(eval("9"));Output().PrintS("2=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("2=ERR\n");}
try{var v=(eval("9.0"));Output().PrintS("3=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("3=ERR\n");}
try{var v=(Math.abs("9"));Output().PrintS("4=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("4=ERR\n");}
try{var v=((true==1)?1:0);Output().PrintS("5=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("5=ERR\n");}
try{var v=((false==0)?1:0);Output().PrintS("6=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("6=ERR\n");}
try{var v=((parseFloat("9")==9)?1:0);Output().PrintS("7=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("7=ERR\n");}
try{var v=((parseFloat("9")===9)?1:0);Output().PrintS("8=",v,";",typeof v,";");try{Output().PrintS(v/2);}catch(e){Output().PrintS("DIVERR");}Output().PrintS("\n");}catch(e){Output().PrintS("8=ERR\n");}
"#####, r#####"0=9;number;4
1=8;number;4
2=9;number;4
3=9;number;4.5
4=ERR
5=0;number;0
6=0;number;0
7=1;number;0
8=1;number;0
"#####, include_bytes!("testdata/ks53/typed_hosts.ksbc")),
    (r#####"typed_mutation"#####, r#####"function change(n){return n/2;}
try{var v=9;v/=2;Output().PrintS("0=",v,";",v/2,"\n");}catch(e){Output().PrintS("0=ERR\n");}
try{var v=9.0;v/=2;Output().PrintS("1=",v,";",v/2,"\n");}catch(e){Output().PrintS("1=ERR\n");}
try{var v=9;v/=2.0;Output().PrintS("2=",v,";",v/2,"\n");}catch(e){Output().PrintS("2=ERR\n");}
try{var v=9;v+=2.0;Output().PrintS("3=",v,";",v/2,"\n");}catch(e){Output().PrintS("3=ERR\n");}
try{var v=9.0;v-=2;Output().PrintS("4=",v,";",v/2,"\n");}catch(e){Output().PrintS("4=ERR\n");}
try{var v=9;v*=2.0;Output().PrintS("5=",v,";",v/2,"\n");}catch(e){Output().PrintS("5=ERR\n");}
try{var v=9;v%=2;Output().PrintS("6=",v,";",v/2,"\n");}catch(e){Output().PrintS("6=ERR\n");}
try{var v=-9;v/=2;Output().PrintS("7=",v,";",v/2,"\n");}catch(e){Output().PrintS("7=ERR\n");}
try{var v=2147483647;v++;Output().PrintS("8=",v,";",v/2,"\n");}catch(e){Output().PrintS("8=ERR\n");}
try{var v=9223372036854775807;v++;Output().PrintS("9=",v,";",v/2,"\n");}catch(e){Output().PrintS("9=ERR\n");}
try{var v=9.0;v++;Output().PrintS("10=",v,";",v/2,"\n");}catch(e){Output().PrintS("10=ERR\n");}
try{var v=9.0;v--;Output().PrintS("11=",v,";",v/2,"\n");}catch(e){Output().PrintS("11=ERR\n");}
try{var v=1;v<<=40;Output().PrintS("12=",v,";",v/2,"\n");}catch(e){Output().PrintS("12=ERR\n");}
try{var v=-5;v>>>=2;Output().PrintS("13=",v,";",v/2,"\n");}catch(e){Output().PrintS("13=ERR\n");}
try{var a=new Array();a[0]=9;a[0]/=2;var v=a[0];Output().PrintS("14=",v,";",v/2,"\n");}catch(e){Output().PrintS("14=ERR\n");}
try{var a=new Object();a.n=9.0;a.n/=2;var v=a.n;Output().PrintS("15=",v,";",v/2,"\n");}catch(e){Output().PrintS("15=ERR\n");}
try{var a=9;var v=change(a);Output().PrintS("16=",v,";",v/2,"\n");}catch(e){Output().PrintS("16=ERR\n");}
try{var a=new Array();a[0]=9.0;a[1]=9;var v=a.search(9);Output().PrintS("17=",v,";",v/2,"\n");}catch(e){Output().PrintS("17=ERR\n");}
try{var a=new Array();a[0]=9;a[1]=9.0;var v=a.search(9.0);Output().PrintS("18=",v,";",v/2,"\n");}catch(e){Output().PrintS("18=ERR\n");}
"#####, r#####"0=4;2
1=4.5;2.25
2=4.5;2.25
3=11;5.5
4=7;3.5
5=18;9
6=1;0
7=-4;-2
8=2147483648;1073741824
9=-9223372036854775808;-4611686018427387904
10=10;5
11=8;4
12=1099511627776;549755813888
13=1073741822;536870911
14=4;2
15=4.5;2.25
16=4;2
17=1;0
18=0;0
"#####, include_bytes!("testdata/ks53/typed_mutation.ksbc")),
];

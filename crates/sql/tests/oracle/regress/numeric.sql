-- Ported from PostgreSQL 17 src/test/regress/sql/numeric.sql (PostgreSQL
-- Licence) by scripts/pg-oracle.py regress: its tables pscale can hold, then
-- each query statement, described; 15 left out that use a psql
-- variable (0) or fail in Postgres only for an object of the suite
-- not ported.
CREATE TABLE CHAR_TBL(f1 char(4));
CREATE TABLE FLOAT8_TBL(f1 float8);
CREATE TABLE INT2_TBL(f1 int2);
CREATE TABLE INT4_TBL(f1 int4);
CREATE TABLE INT8_TBL(q1 int8, q2 int8);
CREATE TABLE TEXT_TBL (f1 text);
CREATE TABLE VARCHAR_TBL(f1 varchar(4));
CREATE TABLE num_data (id int4, val numeric(210,10));
CREATE TABLE num_exp_add (id1 int4, id2 int4, expected numeric(210,10));
CREATE TABLE num_exp_sub (id1 int4, id2 int4, expected numeric(210,10));
CREATE TABLE num_exp_div (id1 int4, id2 int4, expected numeric(210,10));
CREATE TABLE num_exp_mul (id1 int4, id2 int4, expected numeric(210,10));
CREATE TABLE num_exp_sqrt (id int4, expected numeric(210,10));
CREATE TABLE num_exp_ln (id int4, expected numeric(210,10));
CREATE TABLE num_exp_log10 (id int4, expected numeric(210,10));
CREATE TABLE num_exp_power_10_ln (id int4, expected numeric(210,10));
CREATE TABLE num_result (id1 int4, id2 int4, result numeric(210,10));
CREATE TABLE fract_only (id int, val numeric(4,4));
CREATE TABLE ceil_floor_round (a numeric);
CREATE TABLE width_bucket_test (operand_num numeric, operand_f8 float8);
CREATE TABLE num_input_test (n1 numeric);
CREATE TABLE num_variance (a numeric);
--# describe
INSERT INTO num_exp_add VALUES (0,0,'0')
--# describe
INSERT INTO num_exp_sub VALUES (0,0,'0')
--# describe
INSERT INTO num_exp_mul VALUES (0,0,'0')
--# describe
INSERT INTO num_exp_div VALUES (0,0,'NaN')
--# describe
INSERT INTO num_exp_add VALUES (0,1,'0')
--# describe
INSERT INTO num_exp_sub VALUES (0,1,'0')
--# describe
INSERT INTO num_exp_mul VALUES (0,1,'0')
--# describe
INSERT INTO num_exp_div VALUES (0,1,'NaN')
--# describe
INSERT INTO num_exp_add VALUES (0,2,'-34338492.215397047')
--# describe
INSERT INTO num_exp_sub VALUES (0,2,'34338492.215397047')
--# describe
INSERT INTO num_exp_mul VALUES (0,2,'0')
--# describe
INSERT INTO num_exp_div VALUES (0,2,'0')
--# describe
INSERT INTO num_exp_add VALUES (0,3,'4.31')
--# describe
INSERT INTO num_exp_sub VALUES (0,3,'-4.31')
--# describe
INSERT INTO num_exp_mul VALUES (0,3,'0')
--# describe
INSERT INTO num_exp_div VALUES (0,3,'0')
--# describe
INSERT INTO num_exp_add VALUES (0,4,'7799461.4119')
--# describe
INSERT INTO num_exp_sub VALUES (0,4,'-7799461.4119')
--# describe
INSERT INTO num_exp_mul VALUES (0,4,'0')
--# describe
INSERT INTO num_exp_div VALUES (0,4,'0')
--# describe
INSERT INTO num_exp_add VALUES (0,5,'16397.038491')
--# describe
INSERT INTO num_exp_sub VALUES (0,5,'-16397.038491')
--# describe
INSERT INTO num_exp_mul VALUES (0,5,'0')
--# describe
INSERT INTO num_exp_div VALUES (0,5,'0')
--# describe
INSERT INTO num_exp_add VALUES (0,6,'93901.57763026')
--# describe
INSERT INTO num_exp_sub VALUES (0,6,'-93901.57763026')
--# describe
INSERT INTO num_exp_mul VALUES (0,6,'0')
--# describe
INSERT INTO num_exp_div VALUES (0,6,'0')
--# describe
INSERT INTO num_exp_add VALUES (0,7,'-83028485')
--# describe
INSERT INTO num_exp_sub VALUES (0,7,'83028485')
--# describe
INSERT INTO num_exp_mul VALUES (0,7,'0')
--# describe
INSERT INTO num_exp_div VALUES (0,7,'0')
--# describe
INSERT INTO num_exp_add VALUES (0,8,'74881')
--# describe
INSERT INTO num_exp_sub VALUES (0,8,'-74881')
--# describe
INSERT INTO num_exp_mul VALUES (0,8,'0')
--# describe
INSERT INTO num_exp_div VALUES (0,8,'0')
--# describe
INSERT INTO num_exp_add VALUES (0,9,'-24926804.045047420')
--# describe
INSERT INTO num_exp_sub VALUES (0,9,'24926804.045047420')
--# describe
INSERT INTO num_exp_mul VALUES (0,9,'0')
--# describe
INSERT INTO num_exp_div VALUES (0,9,'0')
--# describe
INSERT INTO num_exp_add VALUES (1,0,'0')
--# describe
INSERT INTO num_exp_sub VALUES (1,0,'0')
--# describe
INSERT INTO num_exp_mul VALUES (1,0,'0')
--# describe
INSERT INTO num_exp_div VALUES (1,0,'NaN')
--# describe
INSERT INTO num_exp_add VALUES (1,1,'0')
--# describe
INSERT INTO num_exp_sub VALUES (1,1,'0')
--# describe
INSERT INTO num_exp_mul VALUES (1,1,'0')
--# describe
INSERT INTO num_exp_div VALUES (1,1,'NaN')
--# describe
INSERT INTO num_exp_add VALUES (1,2,'-34338492.215397047')
--# describe
INSERT INTO num_exp_sub VALUES (1,2,'34338492.215397047')
--# describe
INSERT INTO num_exp_mul VALUES (1,2,'0')
--# describe
INSERT INTO num_exp_div VALUES (1,2,'0')
--# describe
INSERT INTO num_exp_add VALUES (1,3,'4.31')
--# describe
INSERT INTO num_exp_sub VALUES (1,3,'-4.31')
--# describe
INSERT INTO num_exp_mul VALUES (1,3,'0')
--# describe
INSERT INTO num_exp_div VALUES (1,3,'0')
--# describe
INSERT INTO num_exp_add VALUES (1,4,'7799461.4119')
--# describe
INSERT INTO num_exp_sub VALUES (1,4,'-7799461.4119')
--# describe
INSERT INTO num_exp_mul VALUES (1,4,'0')
--# describe
INSERT INTO num_exp_div VALUES (1,4,'0')
--# describe
INSERT INTO num_exp_add VALUES (1,5,'16397.038491')
--# describe
INSERT INTO num_exp_sub VALUES (1,5,'-16397.038491')
--# describe
INSERT INTO num_exp_mul VALUES (1,5,'0')
--# describe
INSERT INTO num_exp_div VALUES (1,5,'0')
--# describe
INSERT INTO num_exp_add VALUES (1,6,'93901.57763026')
--# describe
INSERT INTO num_exp_sub VALUES (1,6,'-93901.57763026')
--# describe
INSERT INTO num_exp_mul VALUES (1,6,'0')
--# describe
INSERT INTO num_exp_div VALUES (1,6,'0')
--# describe
INSERT INTO num_exp_add VALUES (1,7,'-83028485')
--# describe
INSERT INTO num_exp_sub VALUES (1,7,'83028485')
--# describe
INSERT INTO num_exp_mul VALUES (1,7,'0')
--# describe
INSERT INTO num_exp_div VALUES (1,7,'0')
--# describe
INSERT INTO num_exp_add VALUES (1,8,'74881')
--# describe
INSERT INTO num_exp_sub VALUES (1,8,'-74881')
--# describe
INSERT INTO num_exp_mul VALUES (1,8,'0')
--# describe
INSERT INTO num_exp_div VALUES (1,8,'0')
--# describe
INSERT INTO num_exp_add VALUES (1,9,'-24926804.045047420')
--# describe
INSERT INTO num_exp_sub VALUES (1,9,'24926804.045047420')
--# describe
INSERT INTO num_exp_mul VALUES (1,9,'0')
--# describe
INSERT INTO num_exp_div VALUES (1,9,'0')
--# describe
INSERT INTO num_exp_add VALUES (2,0,'-34338492.215397047')
--# describe
INSERT INTO num_exp_sub VALUES (2,0,'-34338492.215397047')
--# describe
INSERT INTO num_exp_mul VALUES (2,0,'0')
--# describe
INSERT INTO num_exp_div VALUES (2,0,'NaN')
--# describe
INSERT INTO num_exp_add VALUES (2,1,'-34338492.215397047')
--# describe
INSERT INTO num_exp_sub VALUES (2,1,'-34338492.215397047')
--# describe
INSERT INTO num_exp_mul VALUES (2,1,'0')
--# describe
INSERT INTO num_exp_div VALUES (2,1,'NaN')
--# describe
INSERT INTO num_exp_add VALUES (2,2,'-68676984.430794094')
--# describe
INSERT INTO num_exp_sub VALUES (2,2,'0')
--# describe
INSERT INTO num_exp_mul VALUES (2,2,'1179132047626883.596862135856320209')
--# describe
INSERT INTO num_exp_div VALUES (2,2,'1.00000000000000000000')
--# describe
INSERT INTO num_exp_add VALUES (2,3,'-34338487.905397047')
--# describe
INSERT INTO num_exp_sub VALUES (2,3,'-34338496.525397047')
--# describe
INSERT INTO num_exp_mul VALUES (2,3,'-147998901.44836127257')
--# describe
INSERT INTO num_exp_div VALUES (2,3,'-7967167.56737750510440835266')
--# describe
INSERT INTO num_exp_add VALUES (2,4,'-26539030.803497047')
--# describe
INSERT INTO num_exp_sub VALUES (2,4,'-42137953.627297047')
--# describe
INSERT INTO num_exp_mul VALUES (2,4,'-267821744976817.8111137106593')
--# describe
INSERT INTO num_exp_div VALUES (2,4,'-4.40267480046830116685')
--# describe
INSERT INTO num_exp_add VALUES (2,5,'-34322095.176906047')
--# describe
INSERT INTO num_exp_sub VALUES (2,5,'-34354889.253888047')
--# describe
INSERT INTO num_exp_mul VALUES (2,5,'-563049578578.769242506736077')
--# describe
INSERT INTO num_exp_div VALUES (2,5,'-2094.18866914563535496429')
--# describe
INSERT INTO num_exp_add VALUES (2,6,'-34244590.637766787')
--# describe
INSERT INTO num_exp_sub VALUES (2,6,'-34432393.793027307')
--# describe
INSERT INTO num_exp_mul VALUES (2,6,'-3224438592470.18449811926184222')
--# describe
INSERT INTO num_exp_div VALUES (2,6,'-365.68599891479766440940')
--# describe
INSERT INTO num_exp_add VALUES (2,7,'-117366977.215397047')
--# describe
INSERT INTO num_exp_sub VALUES (2,7,'48689992.784602953')
--# describe
INSERT INTO num_exp_mul VALUES (2,7,'2851072985828710.485883795')
--# describe
INSERT INTO num_exp_div VALUES (2,7,'.41357483778485235518')
--# describe
INSERT INTO num_exp_add VALUES (2,8,'-34263611.215397047')
--# describe
INSERT INTO num_exp_sub VALUES (2,8,'-34413373.215397047')
--# describe
INSERT INTO num_exp_mul VALUES (2,8,'-2571300635581.146276407')
--# describe
INSERT INTO num_exp_div VALUES (2,8,'-458.57416721727870888476')
--# describe
INSERT INTO num_exp_add VALUES (2,9,'-59265296.260444467')
--# describe
INSERT INTO num_exp_sub VALUES (2,9,'-9411688.170349627')
--# describe
INSERT INTO num_exp_mul VALUES (2,9,'855948866655588.453741509242968740')
--# describe
INSERT INTO num_exp_div VALUES (2,9,'1.37757299946438931811')
--# describe
INSERT INTO num_exp_add VALUES (3,0,'4.31')
--# describe
INSERT INTO num_exp_sub VALUES (3,0,'4.31')
--# describe
INSERT INTO num_exp_mul VALUES (3,0,'0')
--# describe
INSERT INTO num_exp_div VALUES (3,0,'NaN')
--# describe
INSERT INTO num_exp_add VALUES (3,1,'4.31')
--# describe
INSERT INTO num_exp_sub VALUES (3,1,'4.31')
--# describe
INSERT INTO num_exp_mul VALUES (3,1,'0')
--# describe
INSERT INTO num_exp_div VALUES (3,1,'NaN')
--# describe
INSERT INTO num_exp_add VALUES (3,2,'-34338487.905397047')
--# describe
INSERT INTO num_exp_sub VALUES (3,2,'34338496.525397047')
--# describe
INSERT INTO num_exp_mul VALUES (3,2,'-147998901.44836127257')
--# describe
INSERT INTO num_exp_div VALUES (3,2,'-.00000012551512084352')
--# describe
INSERT INTO num_exp_add VALUES (3,3,'8.62')
--# describe
INSERT INTO num_exp_sub VALUES (3,3,'0')
--# describe
INSERT INTO num_exp_mul VALUES (3,3,'18.5761')
--# describe
INSERT INTO num_exp_div VALUES (3,3,'1.00000000000000000000')
--# describe
INSERT INTO num_exp_add VALUES (3,4,'7799465.7219')
--# describe
INSERT INTO num_exp_sub VALUES (3,4,'-7799457.1019')
--# describe
INSERT INTO num_exp_mul VALUES (3,4,'33615678.685289')
--# describe
INSERT INTO num_exp_div VALUES (3,4,'.00000055260225961552')
--# describe
INSERT INTO num_exp_add VALUES (3,5,'16401.348491')
--# describe
INSERT INTO num_exp_sub VALUES (3,5,'-16392.728491')
--# describe
INSERT INTO num_exp_mul VALUES (3,5,'70671.23589621')
--# describe
INSERT INTO num_exp_div VALUES (3,5,'.00026285234387695504')
--# describe
INSERT INTO num_exp_add VALUES (3,6,'93905.88763026')
--# describe
INSERT INTO num_exp_sub VALUES (3,6,'-93897.26763026')
--# describe
INSERT INTO num_exp_mul VALUES (3,6,'404715.7995864206')
--# describe
INSERT INTO num_exp_div VALUES (3,6,'.00004589912234457595')
--# describe
INSERT INTO num_exp_add VALUES (3,7,'-83028480.69')
--# describe
INSERT INTO num_exp_sub VALUES (3,7,'83028489.31')
--# describe
INSERT INTO num_exp_mul VALUES (3,7,'-357852770.35')
--# describe
INSERT INTO num_exp_div VALUES (3,7,'-.00000005190989574240')
--# describe
INSERT INTO num_exp_add VALUES (3,8,'74885.31')
--# describe
INSERT INTO num_exp_sub VALUES (3,8,'-74876.69')
--# describe
INSERT INTO num_exp_mul VALUES (3,8,'322737.11')
--# describe
INSERT INTO num_exp_div VALUES (3,8,'.00005755799201399553')
--# describe
INSERT INTO num_exp_add VALUES (3,9,'-24926799.735047420')
--# describe
INSERT INTO num_exp_sub VALUES (3,9,'24926808.355047420')
--# describe
INSERT INTO num_exp_mul VALUES (3,9,'-107434525.43415438020')
--# describe
INSERT INTO num_exp_div VALUES (3,9,'-.00000017290624149854')
--# describe
INSERT INTO num_exp_add VALUES (4,0,'7799461.4119')
--# describe
INSERT INTO num_exp_sub VALUES (4,0,'7799461.4119')
--# describe
INSERT INTO num_exp_mul VALUES (4,0,'0')
--# describe
INSERT INTO num_exp_div VALUES (4,0,'NaN')
--# describe
INSERT INTO num_exp_add VALUES (4,1,'7799461.4119')
--# describe
INSERT INTO num_exp_sub VALUES (4,1,'7799461.4119')
--# describe
INSERT INTO num_exp_mul VALUES (4,1,'0')
--# describe
INSERT INTO num_exp_div VALUES (4,1,'NaN')
--# describe
INSERT INTO num_exp_add VALUES (4,2,'-26539030.803497047')
--# describe
INSERT INTO num_exp_sub VALUES (4,2,'42137953.627297047')
--# describe
INSERT INTO num_exp_mul VALUES (4,2,'-267821744976817.8111137106593')
--# describe
INSERT INTO num_exp_div VALUES (4,2,'-.22713465002993920385')
--# describe
INSERT INTO num_exp_add VALUES (4,3,'7799465.7219')
--# describe
INSERT INTO num_exp_sub VALUES (4,3,'7799457.1019')
--# describe
INSERT INTO num_exp_mul VALUES (4,3,'33615678.685289')
--# describe
INSERT INTO num_exp_div VALUES (4,3,'1809619.81714617169373549883')
--# describe
INSERT INTO num_exp_add VALUES (4,4,'15598922.8238')
--# describe
INSERT INTO num_exp_sub VALUES (4,4,'0')
--# describe
INSERT INTO num_exp_mul VALUES (4,4,'60831598315717.14146161')
--# describe
INSERT INTO num_exp_div VALUES (4,4,'1.00000000000000000000')
--# describe
INSERT INTO num_exp_add VALUES (4,5,'7815858.450391')
--# describe
INSERT INTO num_exp_sub VALUES (4,5,'7783064.373409')
--# describe
INSERT INTO num_exp_mul VALUES (4,5,'127888068979.9935054429')
--# describe
INSERT INTO num_exp_div VALUES (4,5,'475.66281046305802686061')
--# describe
INSERT INTO num_exp_add VALUES (4,6,'7893362.98953026')
--# describe
INSERT INTO num_exp_sub VALUES (4,6,'7705559.83426974')
--# describe
INSERT INTO num_exp_mul VALUES (4,6,'732381731243.745115764094')
--# describe
INSERT INTO num_exp_div VALUES (4,6,'83.05996138436129499606')
--# describe
INSERT INTO num_exp_add VALUES (4,7,'-75229023.5881')
--# describe
INSERT INTO num_exp_sub VALUES (4,7,'90827946.4119')
--# describe
INSERT INTO num_exp_mul VALUES (4,7,'-647577464846017.9715')
--# describe
INSERT INTO num_exp_div VALUES (4,7,'-.09393717604145131637')
--# describe
INSERT INTO num_exp_add VALUES (4,8,'7874342.4119')
--# describe
INSERT INTO num_exp_sub VALUES (4,8,'7724580.4119')
--# describe
INSERT INTO num_exp_mul VALUES (4,8,'584031469984.4839')
--# describe
INSERT INTO num_exp_div VALUES (4,8,'104.15808298366741897143')
--# describe
INSERT INTO num_exp_add VALUES (4,9,'-17127342.633147420')
--# describe
INSERT INTO num_exp_sub VALUES (4,9,'32726265.456947420')
--# describe
INSERT INTO num_exp_mul VALUES (4,9,'-194415646271340.1815956522980')
--# describe
INSERT INTO num_exp_div VALUES (4,9,'-.31289456112403769409')
--# describe
INSERT INTO num_exp_add VALUES (5,0,'16397.038491')
--# describe
INSERT INTO num_exp_sub VALUES (5,0,'16397.038491')
--# describe
INSERT INTO num_exp_mul VALUES (5,0,'0')
--# describe
INSERT INTO num_exp_div VALUES (5,0,'NaN')
--# describe
INSERT INTO num_exp_add VALUES (5,1,'16397.038491')
--# describe
INSERT INTO num_exp_sub VALUES (5,1,'16397.038491')
--# describe
INSERT INTO num_exp_mul VALUES (5,1,'0')
--# describe
INSERT INTO num_exp_div VALUES (5,1,'NaN')
--# describe
INSERT INTO num_exp_add VALUES (5,2,'-34322095.176906047')
--# describe
INSERT INTO num_exp_sub VALUES (5,2,'34354889.253888047')
--# describe
INSERT INTO num_exp_mul VALUES (5,2,'-563049578578.769242506736077')
--# describe
INSERT INTO num_exp_div VALUES (5,2,'-.00047751189505192446')
--# describe
INSERT INTO num_exp_add VALUES (5,3,'16401.348491')
--# describe
INSERT INTO num_exp_sub VALUES (5,3,'16392.728491')
--# describe
INSERT INTO num_exp_mul VALUES (5,3,'70671.23589621')
--# describe
INSERT INTO num_exp_div VALUES (5,3,'3804.41728329466357308584')
--# describe
INSERT INTO num_exp_add VALUES (5,4,'7815858.450391')
--# describe
INSERT INTO num_exp_sub VALUES (5,4,'-7783064.373409')
--# describe
INSERT INTO num_exp_mul VALUES (5,4,'127888068979.9935054429')
--# describe
INSERT INTO num_exp_div VALUES (5,4,'.00210232958726897192')
--# describe
INSERT INTO num_exp_add VALUES (5,5,'32794.076982')
--# describe
INSERT INTO num_exp_sub VALUES (5,5,'0')
--# describe
INSERT INTO num_exp_mul VALUES (5,5,'268862871.275335557081')
--# describe
INSERT INTO num_exp_div VALUES (5,5,'1.00000000000000000000')
--# describe
INSERT INTO num_exp_add VALUES (5,6,'110298.61612126')
--# describe
INSERT INTO num_exp_sub VALUES (5,6,'-77504.53913926')
--# describe
INSERT INTO num_exp_mul VALUES (5,6,'1539707782.76899778633766')
--# describe
INSERT INTO num_exp_div VALUES (5,6,'.17461941433576102689')
--# describe
INSERT INTO num_exp_add VALUES (5,7,'-83012087.961509')
--# describe
INSERT INTO num_exp_sub VALUES (5,7,'83044882.038491')
--# describe
INSERT INTO num_exp_mul VALUES (5,7,'-1361421264394.416135')
--# describe
INSERT INTO num_exp_div VALUES (5,7,'-.00019748690453643710')
--# describe
INSERT INTO num_exp_add VALUES (5,8,'91278.038491')
--# describe
INSERT INTO num_exp_sub VALUES (5,8,'-58483.961509')
--# describe
INSERT INTO num_exp_mul VALUES (5,8,'1227826639.244571')
--# describe
INSERT INTO num_exp_div VALUES (5,8,'.21897461960978085228')
--# describe
INSERT INTO num_exp_add VALUES (5,9,'-24910407.006556420')
--# describe
INSERT INTO num_exp_sub VALUES (5,9,'24943201.083538420')
--# describe
INSERT INTO num_exp_mul VALUES (5,9,'-408725765384.257043660243220')
--# describe
INSERT INTO num_exp_div VALUES (5,9,'-.00065780749354660427')
--# describe
INSERT INTO num_exp_add VALUES (6,0,'93901.57763026')
--# describe
INSERT INTO num_exp_sub VALUES (6,0,'93901.57763026')
--# describe
INSERT INTO num_exp_mul VALUES (6,0,'0')
--# describe
INSERT INTO num_exp_div VALUES (6,0,'NaN')
--# describe
INSERT INTO num_exp_add VALUES (6,1,'93901.57763026')
--# describe
INSERT INTO num_exp_sub VALUES (6,1,'93901.57763026')
--# describe
INSERT INTO num_exp_mul VALUES (6,1,'0')
--# describe
INSERT INTO num_exp_div VALUES (6,1,'NaN')
--# describe
INSERT INTO num_exp_add VALUES (6,2,'-34244590.637766787')
--# describe
INSERT INTO num_exp_sub VALUES (6,2,'34432393.793027307')
--# describe
INSERT INTO num_exp_mul VALUES (6,2,'-3224438592470.18449811926184222')
--# describe
INSERT INTO num_exp_div VALUES (6,2,'-.00273458651128995823')
--# describe
INSERT INTO num_exp_add VALUES (6,3,'93905.88763026')
--# describe
INSERT INTO num_exp_sub VALUES (6,3,'93897.26763026')
--# describe
INSERT INTO num_exp_mul VALUES (6,3,'404715.7995864206')
--# describe
INSERT INTO num_exp_div VALUES (6,3,'21786.90896293735498839907')
--# describe
INSERT INTO num_exp_add VALUES (6,4,'7893362.98953026')
--# describe
INSERT INTO num_exp_sub VALUES (6,4,'-7705559.83426974')
--# describe
INSERT INTO num_exp_mul VALUES (6,4,'732381731243.745115764094')
--# describe
INSERT INTO num_exp_div VALUES (6,4,'.01203949512295682469')
--# describe
INSERT INTO num_exp_add VALUES (6,5,'110298.61612126')
--# describe
INSERT INTO num_exp_sub VALUES (6,5,'77504.53913926')
--# describe
INSERT INTO num_exp_mul VALUES (6,5,'1539707782.76899778633766')
--# describe
INSERT INTO num_exp_div VALUES (6,5,'5.72674008674192359679')
--# describe
INSERT INTO num_exp_add VALUES (6,6,'187803.15526052')
--# describe
INSERT INTO num_exp_sub VALUES (6,6,'0')
--# describe
INSERT INTO num_exp_mul VALUES (6,6,'8817506281.4517452372676676')
--# describe
INSERT INTO num_exp_div VALUES (6,6,'1.00000000000000000000')
--# describe
INSERT INTO num_exp_add VALUES (6,7,'-82934583.42236974')
--# describe
INSERT INTO num_exp_sub VALUES (6,7,'83122386.57763026')
--# describe
INSERT INTO num_exp_mul VALUES (6,7,'-7796505729750.37795610')
--# describe
INSERT INTO num_exp_div VALUES (6,7,'-.00113095617281538980')
--# describe
INSERT INTO num_exp_add VALUES (6,8,'168782.57763026')
--# describe
INSERT INTO num_exp_sub VALUES (6,8,'19020.57763026')
--# describe
INSERT INTO num_exp_mul VALUES (6,8,'7031444034.53149906')
--# describe
INSERT INTO num_exp_div VALUES (6,8,'1.25401073209839612184')
--# describe
INSERT INTO num_exp_add VALUES (6,9,'-24832902.467417160')
--# describe
INSERT INTO num_exp_sub VALUES (6,9,'25020705.622677680')
--# describe
INSERT INTO num_exp_mul VALUES (6,9,'-2340666225110.29929521292692920')
--# describe
INSERT INTO num_exp_div VALUES (6,9,'-.00376709254265256789')
--# describe
INSERT INTO num_exp_add VALUES (7,0,'-83028485')
--# describe
INSERT INTO num_exp_sub VALUES (7,0,'-83028485')
--# describe
INSERT INTO num_exp_mul VALUES (7,0,'0')
--# describe
INSERT INTO num_exp_div VALUES (7,0,'NaN')
--# describe
INSERT INTO num_exp_add VALUES (7,1,'-83028485')
--# describe
INSERT INTO num_exp_sub VALUES (7,1,'-83028485')
--# describe
INSERT INTO num_exp_mul VALUES (7,1,'0')
--# describe
INSERT INTO num_exp_div VALUES (7,1,'NaN')
--# describe
INSERT INTO num_exp_add VALUES (7,2,'-117366977.215397047')
--# describe
INSERT INTO num_exp_sub VALUES (7,2,'-48689992.784602953')
--# describe
INSERT INTO num_exp_mul VALUES (7,2,'2851072985828710.485883795')
--# describe
INSERT INTO num_exp_div VALUES (7,2,'2.41794207151503385700')
--# describe
INSERT INTO num_exp_add VALUES (7,3,'-83028480.69')
--# describe
INSERT INTO num_exp_sub VALUES (7,3,'-83028489.31')
--# describe
INSERT INTO num_exp_mul VALUES (7,3,'-357852770.35')
--# describe
INSERT INTO num_exp_div VALUES (7,3,'-19264149.65197215777262180974')
--# describe
INSERT INTO num_exp_add VALUES (7,4,'-75229023.5881')
--# describe
INSERT INTO num_exp_sub VALUES (7,4,'-90827946.4119')
--# describe
INSERT INTO num_exp_mul VALUES (7,4,'-647577464846017.9715')
--# describe
INSERT INTO num_exp_div VALUES (7,4,'-10.64541262725136247686')
--# describe
INSERT INTO num_exp_add VALUES (7,5,'-83012087.961509')
--# describe
INSERT INTO num_exp_sub VALUES (7,5,'-83044882.038491')
--# describe
INSERT INTO num_exp_mul VALUES (7,5,'-1361421264394.416135')
--# describe
INSERT INTO num_exp_div VALUES (7,5,'-5063.62688881730941836574')
--# describe
INSERT INTO num_exp_add VALUES (7,6,'-82934583.42236974')
--# describe
INSERT INTO num_exp_sub VALUES (7,6,'-83122386.57763026')
--# describe
INSERT INTO num_exp_mul VALUES (7,6,'-7796505729750.37795610')
--# describe
INSERT INTO num_exp_div VALUES (7,6,'-884.20756174009028770294')
--# describe
INSERT INTO num_exp_add VALUES (7,7,'-166056970')
--# describe
INSERT INTO num_exp_sub VALUES (7,7,'0')
--# describe
INSERT INTO num_exp_mul VALUES (7,7,'6893729321395225')
--# describe
INSERT INTO num_exp_div VALUES (7,7,'1.00000000000000000000')
--# describe
INSERT INTO num_exp_add VALUES (7,8,'-82953604')
--# describe
INSERT INTO num_exp_sub VALUES (7,8,'-83103366')
--# describe
INSERT INTO num_exp_mul VALUES (7,8,'-6217255985285')
--# describe
INSERT INTO num_exp_div VALUES (7,8,'-1108.80577182462841041118')
--# describe
INSERT INTO num_exp_add VALUES (7,9,'-107955289.045047420')
--# describe
INSERT INTO num_exp_sub VALUES (7,9,'-58101680.954952580')
--# describe
INSERT INTO num_exp_mul VALUES (7,9,'2069634775752159.035758700')
--# describe
INSERT INTO num_exp_div VALUES (7,9,'3.33089171198810413382')
--# describe
INSERT INTO num_exp_add VALUES (8,0,'74881')
--# describe
INSERT INTO num_exp_sub VALUES (8,0,'74881')
--# describe
INSERT INTO num_exp_mul VALUES (8,0,'0')
--# describe
INSERT INTO num_exp_div VALUES (8,0,'NaN')
--# describe
INSERT INTO num_exp_add VALUES (8,1,'74881')
--# describe
INSERT INTO num_exp_sub VALUES (8,1,'74881')
--# describe
INSERT INTO num_exp_mul VALUES (8,1,'0')
--# describe
INSERT INTO num_exp_div VALUES (8,1,'NaN')
--# describe
INSERT INTO num_exp_add VALUES (8,2,'-34263611.215397047')
--# describe
INSERT INTO num_exp_sub VALUES (8,2,'34413373.215397047')
--# describe
INSERT INTO num_exp_mul VALUES (8,2,'-2571300635581.146276407')
--# describe
INSERT INTO num_exp_div VALUES (8,2,'-.00218067233500788615')
--# describe
INSERT INTO num_exp_add VALUES (8,3,'74885.31')
--# describe
INSERT INTO num_exp_sub VALUES (8,3,'74876.69')
--# describe
INSERT INTO num_exp_mul VALUES (8,3,'322737.11')
--# describe
INSERT INTO num_exp_div VALUES (8,3,'17373.78190255220417633410')
--# describe
INSERT INTO num_exp_add VALUES (8,4,'7874342.4119')
--# describe
INSERT INTO num_exp_sub VALUES (8,4,'-7724580.4119')
--# describe
INSERT INTO num_exp_mul VALUES (8,4,'584031469984.4839')
--# describe
INSERT INTO num_exp_div VALUES (8,4,'.00960079113741758956')
--# describe
INSERT INTO num_exp_add VALUES (8,5,'91278.038491')
--# describe
INSERT INTO num_exp_sub VALUES (8,5,'58483.961509')
--# describe
INSERT INTO num_exp_mul VALUES (8,5,'1227826639.244571')
--# describe
INSERT INTO num_exp_div VALUES (8,5,'4.56673929509287019456')
--# describe
INSERT INTO num_exp_add VALUES (8,6,'168782.57763026')
--# describe
INSERT INTO num_exp_sub VALUES (8,6,'-19020.57763026')
--# describe
INSERT INTO num_exp_mul VALUES (8,6,'7031444034.53149906')
--# describe
INSERT INTO num_exp_div VALUES (8,6,'.79744134113322314424')
--# describe
INSERT INTO num_exp_add VALUES (8,7,'-82953604')
--# describe
INSERT INTO num_exp_sub VALUES (8,7,'83103366')
--# describe
INSERT INTO num_exp_mul VALUES (8,7,'-6217255985285')
--# describe
INSERT INTO num_exp_div VALUES (8,7,'-.00090187120721280172')
--# describe
INSERT INTO num_exp_add VALUES (8,8,'149762')
--# describe
INSERT INTO num_exp_sub VALUES (8,8,'0')
--# describe
INSERT INTO num_exp_mul VALUES (8,8,'5607164161')
--# describe
INSERT INTO num_exp_div VALUES (8,8,'1.00000000000000000000')
--# describe
INSERT INTO num_exp_add VALUES (8,9,'-24851923.045047420')
--# describe
INSERT INTO num_exp_sub VALUES (8,9,'25001685.045047420')
--# describe
INSERT INTO num_exp_mul VALUES (8,9,'-1866544013697.195857020')
--# describe
INSERT INTO num_exp_div VALUES (8,9,'-.00300403532938582735')
--# describe
INSERT INTO num_exp_add VALUES (9,0,'-24926804.045047420')
--# describe
INSERT INTO num_exp_sub VALUES (9,0,'-24926804.045047420')
--# describe
INSERT INTO num_exp_mul VALUES (9,0,'0')
--# describe
INSERT INTO num_exp_div VALUES (9,0,'NaN')
--# describe
INSERT INTO num_exp_add VALUES (9,1,'-24926804.045047420')
--# describe
INSERT INTO num_exp_sub VALUES (9,1,'-24926804.045047420')
--# describe
INSERT INTO num_exp_mul VALUES (9,1,'0')
--# describe
INSERT INTO num_exp_div VALUES (9,1,'NaN')
--# describe
INSERT INTO num_exp_add VALUES (9,2,'-59265296.260444467')
--# describe
INSERT INTO num_exp_sub VALUES (9,2,'9411688.170349627')
--# describe
INSERT INTO num_exp_mul VALUES (9,2,'855948866655588.453741509242968740')
--# describe
INSERT INTO num_exp_div VALUES (9,2,'.72591434384152961526')
--# describe
INSERT INTO num_exp_add VALUES (9,3,'-24926799.735047420')
--# describe
INSERT INTO num_exp_sub VALUES (9,3,'-24926808.355047420')
--# describe
INSERT INTO num_exp_mul VALUES (9,3,'-107434525.43415438020')
--# describe
INSERT INTO num_exp_div VALUES (9,3,'-5783481.21694835730858468677')
--# describe
INSERT INTO num_exp_add VALUES (9,4,'-17127342.633147420')
--# describe
INSERT INTO num_exp_sub VALUES (9,4,'-32726265.456947420')
--# describe
INSERT INTO num_exp_mul VALUES (9,4,'-194415646271340.1815956522980')
--# describe
INSERT INTO num_exp_div VALUES (9,4,'-3.19596478892958416484')
--# describe
INSERT INTO num_exp_add VALUES (9,5,'-24910407.006556420')
--# describe
INSERT INTO num_exp_sub VALUES (9,5,'-24943201.083538420')
--# describe
INSERT INTO num_exp_mul VALUES (9,5,'-408725765384.257043660243220')
--# describe
INSERT INTO num_exp_div VALUES (9,5,'-1520.20159364322004505807')
--# describe
INSERT INTO num_exp_add VALUES (9,6,'-24832902.467417160')
--# describe
INSERT INTO num_exp_sub VALUES (9,6,'-25020705.622677680')
--# describe
INSERT INTO num_exp_mul VALUES (9,6,'-2340666225110.29929521292692920')
--# describe
INSERT INTO num_exp_div VALUES (9,6,'-265.45671195426965751280')
--# describe
INSERT INTO num_exp_add VALUES (9,7,'-107955289.045047420')
--# describe
INSERT INTO num_exp_sub VALUES (9,7,'58101680.954952580')
--# describe
INSERT INTO num_exp_mul VALUES (9,7,'2069634775752159.035758700')
--# describe
INSERT INTO num_exp_div VALUES (9,7,'.30021990699995814689')
--# describe
INSERT INTO num_exp_add VALUES (9,8,'-24851923.045047420')
--# describe
INSERT INTO num_exp_sub VALUES (9,8,'-25001685.045047420')
--# describe
INSERT INTO num_exp_mul VALUES (9,8,'-1866544013697.195857020')
--# describe
INSERT INTO num_exp_div VALUES (9,8,'-332.88556569820675471748')
--# describe
INSERT INTO num_exp_add VALUES (9,9,'-49853608.090094840')
--# describe
INSERT INTO num_exp_sub VALUES (9,9,'0')
--# describe
INSERT INTO num_exp_mul VALUES (9,9,'621345559900192.420120630048656400')
--# describe
INSERT INTO num_exp_div VALUES (9,9,'1.00000000000000000000')
--# describe
INSERT INTO num_exp_sqrt VALUES (0,'0')
--# describe
INSERT INTO num_exp_sqrt VALUES (1,'0')
--# describe
INSERT INTO num_exp_sqrt VALUES (2,'5859.90547836712524903505')
--# describe
INSERT INTO num_exp_sqrt VALUES (3,'2.07605394920266944396')
--# describe
INSERT INTO num_exp_sqrt VALUES (4,'2792.75158435189147418923')
--# describe
INSERT INTO num_exp_sqrt VALUES (5,'128.05092147657509145473')
--# describe
INSERT INTO num_exp_sqrt VALUES (6,'306.43364311096782703406')
--# describe
INSERT INTO num_exp_sqrt VALUES (7,'9111.99676251039939975230')
--# describe
INSERT INTO num_exp_sqrt VALUES (8,'273.64392922189960397542')
--# describe
INSERT INTO num_exp_sqrt VALUES (9,'4992.67503899937593364766')
--# describe
INSERT INTO num_exp_ln VALUES (0,'NaN')
--# describe
INSERT INTO num_exp_ln VALUES (1,'NaN')
--# describe
INSERT INTO num_exp_ln VALUES (2,'17.35177750493897715514')
--# describe
INSERT INTO num_exp_ln VALUES (3,'1.46093790411565641971')
--# describe
INSERT INTO num_exp_ln VALUES (4,'15.86956523951936572464')
--# describe
INSERT INTO num_exp_ln VALUES (5,'9.70485601768871834038')
--# describe
INSERT INTO num_exp_ln VALUES (6,'11.45000246622944403127')
--# describe
INSERT INTO num_exp_ln VALUES (7,'18.23469429965478772991')
--# describe
INSERT INTO num_exp_ln VALUES (8,'11.22365546576315513668')
--# describe
INSERT INTO num_exp_ln VALUES (9,'17.03145425013166006962')
--# describe
INSERT INTO num_exp_log10 VALUES (0,'NaN')
--# describe
INSERT INTO num_exp_log10 VALUES (1,'NaN')
--# describe
INSERT INTO num_exp_log10 VALUES (2,'7.53578122160797276459')
--# describe
INSERT INTO num_exp_log10 VALUES (3,'.63447727016073160075')
--# describe
INSERT INTO num_exp_log10 VALUES (4,'6.89206461372691743345')
--# describe
INSERT INTO num_exp_log10 VALUES (5,'4.21476541614777768626')
--# describe
INSERT INTO num_exp_log10 VALUES (6,'4.97267288886207207671')
--# describe
INSERT INTO num_exp_log10 VALUES (7,'7.91922711353275546914')
--# describe
INSERT INTO num_exp_log10 VALUES (8,'4.87437163556421004138')
--# describe
INSERT INTO num_exp_log10 VALUES (9,'7.39666659961986567059')
--# describe
INSERT INTO num_exp_power_10_ln VALUES (0,'NaN')
--# describe
INSERT INTO num_exp_power_10_ln VALUES (1,'NaN')
--# describe
INSERT INTO num_exp_power_10_ln VALUES (2,'224790267919917955.13261618583642653184')
--# describe
INSERT INTO num_exp_power_10_ln VALUES (3,'28.90266599445155957393')
--# describe
INSERT INTO num_exp_power_10_ln VALUES (4,'7405685069594999.07733999469386277636')
--# describe
INSERT INTO num_exp_power_10_ln VALUES (5,'5068226527.32127265408584640098')
--# describe
INSERT INTO num_exp_power_10_ln VALUES (6,'281839893606.99372343357047819067')
--# describe
INSERT INTO num_exp_power_10_ln VALUES (7,'1716699575118597095.42330819910640247627')
--# describe
INSERT INTO num_exp_power_10_ln VALUES (8,'167361463828.07491320069016125952')
--# describe
INSERT INTO num_exp_power_10_ln VALUES (9,'107511333880052007.04141124673540337457')
--# describe
INSERT INTO num_data VALUES (0, '0')
--# describe
INSERT INTO num_data VALUES (1, '0')
--# describe
INSERT INTO num_data VALUES (2, '-34338492.215397047')
--# describe
INSERT INTO num_data VALUES (3, '4.31')
--# describe
INSERT INTO num_data VALUES (4, '7799461.4119')
--# describe
INSERT INTO num_data VALUES (5, '16397.038491')
--# describe
INSERT INTO num_data VALUES (6, '93901.57763026')
--# describe
INSERT INTO num_data VALUES (7, '-83028485')
--# describe
INSERT INTO num_data VALUES (8, '74881')
--# describe
INSERT INTO num_data VALUES (9, '-24926804.045047420')
--# describe
DELETE FROM num_result
--# describe
INSERT INTO num_result SELECT t1.id, t2.id, t1.val + t2.val
    FROM num_data t1, num_data t2
--# describe
SELECT t1.id1, t1.id2, t1.result, t2.expected
    FROM num_result t1, num_exp_add t2
    WHERE t1.id1 = t2.id1 AND t1.id2 = t2.id2
    AND t1.result != t2.expected
--# describe
DELETE FROM num_result
--# describe
INSERT INTO num_result SELECT t1.id, t2.id, round(t1.val + t2.val, 10)
    FROM num_data t1, num_data t2
--# describe
SELECT t1.id1, t1.id2, t1.result, round(t2.expected, 10) as expected
    FROM num_result t1, num_exp_add t2
    WHERE t1.id1 = t2.id1 AND t1.id2 = t2.id2
    AND t1.result != round(t2.expected, 10)
--# describe
DELETE FROM num_result
--# describe
INSERT INTO num_result SELECT t1.id, t2.id, t1.val - t2.val
    FROM num_data t1, num_data t2
--# describe
SELECT t1.id1, t1.id2, t1.result, t2.expected
    FROM num_result t1, num_exp_sub t2
    WHERE t1.id1 = t2.id1 AND t1.id2 = t2.id2
    AND t1.result != t2.expected
--# describe
DELETE FROM num_result
--# describe
INSERT INTO num_result SELECT t1.id, t2.id, round(t1.val - t2.val, 40)
    FROM num_data t1, num_data t2
--# describe
SELECT t1.id1, t1.id2, t1.result, round(t2.expected, 40)
    FROM num_result t1, num_exp_sub t2
    WHERE t1.id1 = t2.id1 AND t1.id2 = t2.id2
    AND t1.result != round(t2.expected, 40)
--# describe
DELETE FROM num_result
--# describe
INSERT INTO num_result SELECT t1.id, t2.id, t1.val * t2.val
    FROM num_data t1, num_data t2
--# describe
SELECT t1.id1, t1.id2, t1.result, t2.expected
    FROM num_result t1, num_exp_mul t2
    WHERE t1.id1 = t2.id1 AND t1.id2 = t2.id2
    AND t1.result != t2.expected
--# describe
DELETE FROM num_result
--# describe
INSERT INTO num_result SELECT t1.id, t2.id, round(t1.val * t2.val, 30)
    FROM num_data t1, num_data t2
--# describe
SELECT t1.id1, t1.id2, t1.result, round(t2.expected, 30) as expected
    FROM num_result t1, num_exp_mul t2
    WHERE t1.id1 = t2.id1 AND t1.id2 = t2.id2
    AND t1.result != round(t2.expected, 30)
--# describe
DELETE FROM num_result
--# describe
INSERT INTO num_result SELECT t1.id, t2.id, t1.val / t2.val
    FROM num_data t1, num_data t2
    WHERE t2.val != '0.0'
--# describe
SELECT t1.id1, t1.id2, t1.result, t2.expected
    FROM num_result t1, num_exp_div t2
    WHERE t1.id1 = t2.id1 AND t1.id2 = t2.id2
    AND t1.result != t2.expected
--# describe
DELETE FROM num_result
--# describe
INSERT INTO num_result SELECT t1.id, t2.id, round(t1.val / t2.val, 80)
    FROM num_data t1, num_data t2
    WHERE t2.val != '0.0'
--# describe
SELECT t1.id1, t1.id2, t1.result, round(t2.expected, 80) as expected
    FROM num_result t1, num_exp_div t2
    WHERE t1.id1 = t2.id1 AND t1.id2 = t2.id2
    AND t1.result != round(t2.expected, 80)
--# describe
DELETE FROM num_result
--# describe
INSERT INTO num_result SELECT id, 0, SQRT(ABS(val))
    FROM num_data
--# describe
SELECT t1.id1, t1.result, t2.expected
    FROM num_result t1, num_exp_sqrt t2
    WHERE t1.id1 = t2.id
    AND t1.result != t2.expected
--# describe
DELETE FROM num_result
--# describe
INSERT INTO num_result SELECT id, 0, LN(ABS(val))
    FROM num_data
    WHERE val != '0.0'
--# describe
SELECT t1.id1, t1.result, t2.expected
    FROM num_result t1, num_exp_ln t2
    WHERE t1.id1 = t2.id
    AND t1.result != t2.expected
--# describe
DELETE FROM num_result
--# describe
INSERT INTO num_result SELECT id, 0, LOG(numeric '10', ABS(val))
    FROM num_data
    WHERE val != '0.0'
--# describe
SELECT t1.id1, t1.result, t2.expected
    FROM num_result t1, num_exp_log10 t2
    WHERE t1.id1 = t2.id
    AND t1.result != t2.expected
--# describe
DELETE FROM num_result
--# describe
INSERT INTO num_result SELECT id, 0, POWER(numeric '10', LN(ABS(round(val,200))))
    FROM num_data
    WHERE val != '0.0'
--# describe
SELECT t1.id1, t1.result, t2.expected
    FROM num_result t1, num_exp_power_10_ln t2
    WHERE t1.id1 = t2.id
    AND t1.result != t2.expected
--# describe
WITH v(x) AS
  (VALUES('0'::numeric),('1'),('-1'),('4.2'),('inf'),('-inf'),('nan'))
SELECT x1, x2,
  x1 + x2 AS sum,
  x1 - x2 AS diff,
  x1 * x2 AS prod
FROM v AS v1(x1), v AS v2(x2)
--# describe
WITH v(x) AS
  (VALUES('0'::numeric),('1'),('-1'),('4.2'),('inf'),('-inf'),('nan'))
SELECT x1, x2,
  x1 / x2 AS quot,
  x1 % x2 AS mod,
  div(x1, x2) AS div
FROM v AS v1(x1), v AS v2(x2) WHERE x2 != 0
--# describe
SELECT 'inf'::numeric / '0'
--# describe
SELECT '-inf'::numeric / '0'
--# describe
SELECT 'nan'::numeric / '0'
--# describe
SELECT '0'::numeric / '0'
--# describe
SELECT 'inf'::numeric % '0'
--# describe
SELECT '-inf'::numeric % '0'
--# describe
SELECT 'nan'::numeric % '0'
--# describe
SELECT '0'::numeric % '0'
--# describe
SELECT div('inf'::numeric, '0')
--# describe
SELECT div('-inf'::numeric, '0')
--# describe
SELECT div('nan'::numeric, '0')
--# describe
SELECT div('0'::numeric, '0')
--# describe
WITH v(x) AS
  (VALUES('0'::numeric),('1'),('-1'),('4.2'),('-7.777'),('inf'),('-inf'),('nan'))
SELECT x, -x as minusx, abs(x), floor(x), ceil(x), sign(x), numeric_inc(x) as inc
FROM v
--# describe
WITH v(x) AS
  (VALUES('0'::numeric),('1'),('-1'),('4.2'),('-7.777'),('inf'),('-inf'),('nan'))
SELECT x, round(x), round(x,1) as round1, trunc(x), trunc(x,1) as trunc1
FROM v
--# describe
WITH v(x) AS
  (VALUES('0'::numeric),('1'),('-1'),('4.2'),('-7.777'),('1e340'),('-1e340'),
         ('inf'),('-inf'),('nan'),
         ('inf'),('-inf'),('nan'))
SELECT substring(x::text, 1, 32)
FROM v ORDER BY x
--# describe
WITH v(x) AS
  (VALUES('0'::numeric),('1'),('4.2'),('inf'),('nan'))
SELECT x, sqrt(x)
FROM v
--# describe
SELECT sqrt('-1'::numeric)
--# describe
SELECT sqrt('-inf'::numeric)
--# describe
WITH v(x) AS
  (VALUES('1'::numeric),('4.2'),('inf'),('nan'))
SELECT x,
  log(x),
  log10(x),
  ln(x)
FROM v
--# describe
SELECT ln('0'::numeric)
--# describe
SELECT ln('-1'::numeric)
--# describe
SELECT ln('-inf'::numeric)
--# describe
WITH v(x) AS
  (VALUES('2'::numeric),('4.2'),('inf'),('nan'))
SELECT x1, x2,
  log(x1, x2)
FROM v AS v1(x1), v AS v2(x2)
--# describe
SELECT log('0'::numeric, '10')
--# describe
SELECT log('10'::numeric, '0')
--# describe
SELECT log('-inf'::numeric, '10')
--# describe
SELECT log('10'::numeric, '-inf')
--# describe
SELECT log('inf'::numeric, '0')
--# describe
SELECT log('inf'::numeric, '-inf')
--# describe
SELECT log('-inf'::numeric, 'inf')
--# describe
WITH v(x) AS
  (VALUES('0'::numeric),('1'),('2'),('4.2'),('inf'),('nan'))
SELECT x1, x2,
  power(x1, x2)
FROM v AS v1(x1), v AS v2(x2) WHERE x1 != 0 OR x2 >= 0
--# describe
SELECT power('0'::numeric, '-1')
--# describe
SELECT power('0'::numeric, '-inf')
--# describe
SELECT power('-1'::numeric, 'inf')
--# describe
SELECT power('-2'::numeric, '3')
--# describe
SELECT power('-2'::numeric, '3.3')
--# describe
SELECT power('-2'::numeric, '-1')
--# describe
SELECT power('-2'::numeric, '-1.5')
--# describe
SELECT power('-2'::numeric, 'inf')
--# describe
SELECT power('-2'::numeric, '-inf')
--# describe
SELECT power('inf'::numeric, '-2')
--# describe
SELECT power('inf'::numeric, '-inf')
--# describe
SELECT power('-inf'::numeric, '2')
--# describe
SELECT power('-inf'::numeric, '3')
--# describe
SELECT power('-inf'::numeric, '4.5')
--# describe
SELECT power('-inf'::numeric, '-2')
--# describe
SELECT power('-inf'::numeric, '-3')
--# describe
SELECT power('-inf'::numeric, '0')
--# describe
SELECT power('-inf'::numeric, 'inf')
--# describe
SELECT power('-inf'::numeric, '-inf')
--# describe
SELECT AVG(val) FROM num_data
--# describe
SELECT MAX(val) FROM num_data
--# describe
SELECT MIN(val) FROM num_data
--# describe
SELECT STDDEV(val) FROM num_data
--# describe
SELECT VARIANCE(val) FROM num_data
--# describe
INSERT INTO fract_only VALUES (1, '0.0')
--# describe
INSERT INTO fract_only VALUES (2, '0.1')
--# describe
INSERT INTO fract_only VALUES (3, '1.0')
--# describe
INSERT INTO fract_only VALUES (4, '-0.9999')
--# describe
INSERT INTO fract_only VALUES (5, '0.99994')
--# describe
INSERT INTO fract_only VALUES (6, '0.99995')
--# describe
INSERT INTO fract_only VALUES (7, '0.00001')
--# describe
INSERT INTO fract_only VALUES (8, '0.00017')
--# describe
INSERT INTO fract_only VALUES (9, 'NaN')
--# describe
INSERT INTO fract_only VALUES (10, 'Inf')
--# describe
INSERT INTO fract_only VALUES (11, '-Inf')
--# describe
SELECT * FROM fract_only
--# describe
SELECT (-9223372036854775808.5)::int8
--# describe
SELECT (-9223372036854775808.4)::int8
--# describe
SELECT 9223372036854775807.4::int8
--# describe
SELECT 9223372036854775807.5::int8
--# describe
SELECT (-2147483648.5)::int4
--# describe
SELECT (-2147483648.4)::int4
--# describe
SELECT 2147483647.4::int4
--# describe
SELECT 2147483647.5::int4
--# describe
SELECT (-32768.5)::int2
--# describe
SELECT (-32768.4)::int2
--# describe
SELECT 32767.4::int2
--# describe
SELECT 32767.5::int2
--# describe
SELECT 'NaN'::float8::numeric
--# describe
SELECT 'Infinity'::float8::numeric
--# describe
SELECT '-Infinity'::float8::numeric
--# describe
SELECT 'NaN'::numeric::float8
--# describe
SELECT 'Infinity'::numeric::float8
--# describe
SELECT '-Infinity'::numeric::float8
--# describe
SELECT 'NaN'::float4::numeric
--# describe
SELECT 'Infinity'::float4::numeric
--# describe
SELECT '-Infinity'::float4::numeric
--# describe
SELECT 'NaN'::numeric::float4
--# describe
SELECT 'Infinity'::numeric::float4
--# describe
SELECT '-Infinity'::numeric::float4
--# describe
SELECT '42'::int2::numeric
--# describe
SELECT 'NaN'::numeric::int2
--# describe
SELECT 'Infinity'::numeric::int2
--# describe
SELECT '-Infinity'::numeric::int2
--# describe
SELECT 'NaN'::numeric::int4
--# describe
SELECT 'Infinity'::numeric::int4
--# describe
SELECT '-Infinity'::numeric::int4
--# describe
SELECT 'NaN'::numeric::int8
--# describe
SELECT 'Infinity'::numeric::int8
--# describe
SELECT '-Infinity'::numeric::int8
--# describe
INSERT INTO ceil_floor_round VALUES ('-5.5')
--# describe
INSERT INTO ceil_floor_round VALUES ('-5.499999')
--# describe
INSERT INTO ceil_floor_round VALUES ('9.5')
--# describe
INSERT INTO ceil_floor_round VALUES ('9.4999999')
--# describe
INSERT INTO ceil_floor_round VALUES ('0.0')
--# describe
INSERT INTO ceil_floor_round VALUES ('0.0000001')
--# describe
INSERT INTO ceil_floor_round VALUES ('-0.000001')
--# describe
SELECT a, ceil(a), ceiling(a), floor(a), round(a) FROM ceil_floor_round
--# describe
SELECT i as pow,
	round((-2.5 * 10 ^ i)::numeric, -i),
	round((-1.5 * 10 ^ i)::numeric, -i),
	round((-0.5 * 10 ^ i)::numeric, -i),
	round((0.5 * 10 ^ i)::numeric, -i),
	round((1.5 * 10 ^ i)::numeric, -i),
	round((2.5 * 10 ^ i)::numeric, -i)
FROM generate_series(-5,5) AS t(i)
--# describe
SELECT round(4.4e131071, -131071) = 4e131071
--# describe
SELECT round(4.5e131071, -131071) = 5e131071
--# describe
SELECT round(4.5e131071, -131072)
--# describe
SELECT round(5.5e131071, -131072)
--# describe
SELECT round(5.5e131071, -131073)
--# describe
SELECT round(5.5e131071, -1000000)
--# describe
SELECT round(5e-16383, 1000000) = 5e-16383
--# describe
SELECT round(5e-16383, 16383) = 5e-16383
--# describe
SELECT round(5e-16383, 16382) = 1e-16382
--# describe
SELECT round(5e-16383, 16381) = 0
--# describe
SELECT trunc(9.9e131071, -131071) = 9e131071
--# describe
SELECT trunc(9.9e131071, -131072)
--# describe
SELECT trunc(9.9e131071, -131073)
--# describe
SELECT trunc(9.9e131071, -1000000)
--# describe
SELECT trunc(5e-16383, 1000000) = 5e-16383
--# describe
SELECT trunc(5e-16383, 16383) = 5e-16383
--# describe
SELECT trunc(5e-16383, 16382) = 0
--# describe
SELECT width_bucket(5.0, 3.0, 4.0, 0)
--# describe
SELECT width_bucket(5.0, 3.0, 4.0, -5)
--# describe
SELECT width_bucket(3.5, 3.0, 3.0, 888)
--# describe
SELECT width_bucket(5.0::float8, 3.0::float8, 4.0::float8, 0)
--# describe
SELECT width_bucket(5.0::float8, 3.0::float8, 4.0::float8, -5)
--# describe
SELECT width_bucket(3.5::float8, 3.0::float8, 3.0::float8, 888)
--# describe
SELECT width_bucket('NaN', 3.0, 4.0, 888)
--# describe
SELECT width_bucket(0::float8, 'NaN', 4.0::float8, 888)
--# describe
SELECT width_bucket(2.0, 3.0, '-inf', 888)
--# describe
SELECT width_bucket(0::float8, '-inf', 4.0::float8, 888)
--# describe
UPDATE width_bucket_test SET operand_f8 = operand_num::float8
--# describe
SELECT
    operand_num,
    width_bucket(operand_num, 0, 10, 5) AS wb_1,
    width_bucket(operand_f8, 0, 10, 5) AS wb_1f,
    width_bucket(operand_num, 10, 0, 5) AS wb_2,
    width_bucket(operand_f8, 10, 0, 5) AS wb_2f,
    width_bucket(operand_num, 2, 8, 4) AS wb_3,
    width_bucket(operand_f8, 2, 8, 4) AS wb_3f,
    width_bucket(operand_num, 5.0, 5.5, 20) AS wb_4,
    width_bucket(operand_f8, 5.0, 5.5, 20) AS wb_4f,
    width_bucket(operand_num, -25, 25, 10) AS wb_5,
    width_bucket(operand_f8, -25, 25, 10) AS wb_5f
    FROM width_bucket_test
--# describe
SELECT width_bucket(0.0::numeric, 'Infinity'::numeric, 5, 10)
--# describe
SELECT width_bucket(0.0::numeric, 5, '-Infinity'::numeric, 20)
--# describe
SELECT width_bucket('Infinity'::numeric, 1, 10, 10),
       width_bucket('-Infinity'::numeric, 1, 10, 10)
--# describe
SELECT width_bucket(0.0::float8, 'Infinity'::float8, 5, 10)
--# describe
SELECT width_bucket(0.0::float8, 5, '-Infinity'::float8, 20)
--# describe
SELECT width_bucket('Infinity'::float8, 1, 10, 10),
       width_bucket('-Infinity'::float8, 1, 10, 10)
--# describe
SELECT x, width_bucket(x::float8, 10, 100, 9) as flt,
       width_bucket(x::numeric, 10, 100, 9) as num
FROM generate_series(0, 110, 10) x
--# describe
SELECT x, width_bucket(x::float8, 100, 10, 9) as flt,
       width_bucket(x::numeric, 100, 10, 9) as num
FROM generate_series(0, 110, 10) x
--# describe
SELECT width_bucket(0, -1e100::numeric, 1, 10)
--# describe
SELECT width_bucket(0, -1e100::float8, 1, 10)
--# describe
SELECT width_bucket(1, 1e100::numeric, 0, 10)
--# describe
SELECT width_bucket(1, 1e100::float8, 0, 10)
--# describe
SELECT oper, low, high, cnt, width_bucket(oper, low, high, cnt)
FROM
  (SELECT 1.797e+308::float8 AS big, 5e-324::float8 AS tiny) as v,
  LATERAL (VALUES
    (10.5::float8, -big, big, 1),
    (10.5::float8, -big, big, 2),
    (10.5::float8, -big, big, 3),
    (big / 4, -big / 2, big / 2, 10),
    (10.5::float8, big, -big, 1),
    (10.5::float8, big, -big, 2),
    (10.5::float8, big, -big, 3),
    (big / 4, big / 2, -big / 2, 10),
    (0, 0, tiny, 4),
    (tiny, 0, tiny, 4),
    (0, 0, 1, 2147483647),
    (1, 1, 0, 2147483647)
  ) as sample(oper, low, high, cnt)
--# describe
SELECT width_bucket(1::float8, 0, 1, 2147483647)
--# describe
SELECT width_bucket(0::float8, 1, 0, 2147483647)
--# describe
SELECT to_char(val, '9G999G999G999G999G999')
	FROM num_data
--# describe
SELECT to_char(val, '9G999G999G999G999G999D999G999G999G999G999')
	FROM num_data
--# describe
SELECT to_char(val, '9999999999999999.999999999999999PR')
	FROM num_data
--# describe
SELECT to_char(val, '9999999999999999.999999999999999S')
	FROM num_data
--# describe
SELECT to_char(val, 'MI9999999999999999.999999999999999')     FROM num_data
--# describe
SELECT to_char(val, 'FMS9999999999999999.999999999999999')    FROM num_data
--# describe
SELECT to_char(val, 'FM9999999999999999.999999999999999THPR') FROM num_data
--# describe
SELECT to_char(val, 'SG9999999999999999.999999999999999th')   FROM num_data
--# describe
SELECT to_char(val, '0999999999999999.999999999999999')       FROM num_data
--# describe
SELECT to_char(val, 'S0999999999999999.999999999999999')      FROM num_data
--# describe
SELECT to_char(val, 'FM0999999999999999.999999999999999')     FROM num_data
--# describe
SELECT to_char(val, 'FM9999999999999999.099999999999999') 	FROM num_data
--# describe
SELECT to_char(val, 'FM9999999999990999.990999999999999') 	FROM num_data
--# describe
SELECT to_char(val, 'FM0999999999999999.999909999999999') 	FROM num_data
--# describe
SELECT to_char(val, 'FM9999999990999999.099999999999999') 	FROM num_data
--# describe
SELECT to_char(val, 'L9999999999999999.099999999999999')	FROM num_data
--# describe
SELECT to_char(val, 'FM9999999999999999.99999999999999')	FROM num_data
--# describe
SELECT to_char(val, 'S 9 9 9 9 9 9 9 9 9 9 9 9 9 9 9 9 . 9 9 9 9 9 9 9 9 9 9 9 9 9 9 9 9 9') FROM num_data
--# describe
SELECT to_char(val, 'FMS 9 9 9 9 9 9 9 9 9 9 9 9 9 9 9 9 . 9 9 9 9 9 9 9 9 9 9 9 9 9 9 9 9 9') FROM num_data
--# describe
SELECT to_char(val, E'99999 "text" 9999 "9999" 999 "\\"text between quote marks\\"" 9999') FROM num_data
--# describe
SELECT to_char(val, '999999SG9999999999')			FROM num_data
--# describe
SELECT to_char(val, 'FM9999999999999999.999999999999999')	FROM num_data
--# describe
SELECT to_char(val, '9.999EEEE')				FROM num_data
--# describe
WITH v(val) AS
  (VALUES('0'::numeric),('-4.2'),('4.2e9'),('1.2e-5'),('inf'),('-inf'),('nan'))
SELECT val,
  to_char(val, '9.999EEEE') as numeric,
  to_char(val::float8, '9.999EEEE') as float8,
  to_char(val::float4, '9.999EEEE') as float4
FROM v
--# describe
WITH v(exp) AS
  (VALUES(-16379),(-16378),(-1234),(-789),(-45),(-5),(-4),(-3),(-2),(-1),(0),
         (1),(2),(3),(4),(5),(38),(275),(2345),(45678),(131070),(131071))
SELECT exp,
  to_char(('1.2345e'||exp)::numeric, '9.999EEEE') as numeric
FROM v
--# describe
WITH v(val) AS
  (VALUES('0'::numeric),('-4.2'),('4.2e9'),('1.2e-5'),('inf'),('-inf'),('nan'))
SELECT val,
  to_char(val, 'MI9999999999.99') as numeric,
  to_char(val::float8, 'MI9999999999.99') as float8,
  to_char(val::float4, 'MI9999999999.99') as float4
FROM v
--# describe
WITH v(val) AS
  (VALUES('0'::numeric),('-4.2'),('4.2e9'),('1.2e-5'),('inf'),('-inf'),('nan'))
SELECT val,
  to_char(val, 'MI99.99') as numeric,
  to_char(val::float8, 'MI99.99') as float8,
  to_char(val::float4, 'MI99.99') as float4
FROM v
--# describe
SELECT to_char('100'::numeric, 'FM999.9')
--# describe
SELECT to_char('100'::numeric, 'FM999.')
--# describe
SELECT to_char('100'::numeric, 'FM999')
--# describe
SELECT to_char('12345678901'::float8, 'FM9999999999D9999900000000000000000')
--# describe
SELECT to_char('100'::numeric, 'foo999')
--# describe
SELECT to_char('100'::numeric, 'f\oo999')
--# describe
SELECT to_char('100'::numeric, 'f\\oo999')
--# describe
SELECT to_char('100'::numeric, 'f\"oo999')
--# describe
SELECT to_char('100'::numeric, 'f\\"oo999')
--# describe
SELECT to_char('100'::numeric, 'f"ool"999')
--# describe
SELECT to_char('100'::numeric, 'f"\ool"999')
--# describe
SELECT to_char('100'::numeric, 'f"\\ool"999')
--# describe
SELECT to_char('100'::numeric, 'f"ool\"999')
--# describe
SELECT to_char('100'::numeric, 'f"ool\\"999')
--# describe
SELECT to_number('-34,338,492', '99G999G999')
--# describe
SELECT to_number('-34,338,492.654,878', '99G999G999D999G999')
--# describe
SELECT to_number('<564646.654564>', '999999.999999PR')
--# describe
SELECT to_number('0.00001-', '9.999999S')
--# describe
SELECT to_number('5.01-', 'FM9.999999S')
--# describe
SELECT to_number('5.01-', 'FM9.999999MI')
--# describe
SELECT to_number('5 4 4 4 4 8 . 7 8', '9 9 9 9 9 9 . 9 9')
--# describe
SELECT to_number('.01', 'FM9.99')
--# describe
SELECT to_number('.0', '99999999.99999999')
--# describe
SELECT to_number('0', '99.99')
--# describe
SELECT to_number('.-01', 'S99.99')
--# describe
SELECT to_number('.01-', '99.99S')
--# describe
SELECT to_number(' . 0 1-', ' 9 9 . 9 9 S')
--# describe
SELECT to_number('34,50','999,99')
--# describe
SELECT to_number('123,000','999G')
--# describe
SELECT to_number('123456','999G999')
--# describe
SELECT to_number('$1234.56','L9,999.99')
--# describe
SELECT to_number('$1234.56','L99,999.99')
--# describe
SELECT to_number('$1,234.56','L99,999.99')
--# describe
SELECT to_number('1234.56','L99,999.99')
--# describe
SELECT to_number('1,234.56','L99,999.99')
--# describe
SELECT to_number('42nd', '99th')
--# describe
INSERT INTO num_input_test(n1) VALUES (' 123')
--# describe
INSERT INTO num_input_test(n1) VALUES ('   3245874    ')
--# describe
INSERT INTO num_input_test(n1) VALUES ('  -93853')
--# describe
INSERT INTO num_input_test(n1) VALUES ('555.50')
--# describe
INSERT INTO num_input_test(n1) VALUES ('-555.50')
--# describe
INSERT INTO num_input_test(n1) VALUES ('NaN ')
--# describe
INSERT INTO num_input_test(n1) VALUES ('        nan')
--# describe
INSERT INTO num_input_test(n1) VALUES (' inf ')
--# describe
INSERT INTO num_input_test(n1) VALUES (' +inf ')
--# describe
INSERT INTO num_input_test(n1) VALUES (' -inf ')
--# describe
INSERT INTO num_input_test(n1) VALUES (' Infinity ')
--# describe
INSERT INTO num_input_test(n1) VALUES (' +inFinity ')
--# describe
INSERT INTO num_input_test(n1) VALUES (' -INFINITY ')
--# describe
INSERT INTO num_input_test(n1) VALUES ('12_000_000_000')
--# describe
INSERT INTO num_input_test(n1) VALUES ('12_000.123_456')
--# describe
INSERT INTO num_input_test(n1) VALUES ('23_000_000_000e-1_0')
--# describe
INSERT INTO num_input_test(n1) VALUES ('.000_000_000_123e1_0')
--# describe
INSERT INTO num_input_test(n1) VALUES ('.000_000_000_123e+1_1')
--# describe
INSERT INTO num_input_test(n1) VALUES ('0b10001110111100111100001001010')
--# describe
INSERT INTO num_input_test(n1) VALUES ('  -0B_1010_1011_0101_0100_1010_1001_1000_1100_1110_1011_0001_1111_0000_1010_1101_0010  ')
--# describe
INSERT INTO num_input_test(n1) VALUES ('  +0o112402761777 ')
--# describe
INSERT INTO num_input_test(n1) VALUES ('-0O0012_5524_5230_6334_3167_0261')
--# describe
INSERT INTO num_input_test(n1) VALUES ('-0x0000000000000000000000000deadbeef')
--# describe
INSERT INTO num_input_test(n1) VALUES (' 0X_30b1_F33a_6DF0_bD4E_64DF_9BdA_7D15 ')
--# describe
INSERT INTO num_input_test(n1) VALUES ('     ')
--# describe
INSERT INTO num_input_test(n1) VALUES ('   1234   %')
--# describe
INSERT INTO num_input_test(n1) VALUES ('xyz')
--# describe
INSERT INTO num_input_test(n1) VALUES ('- 1234')
--# describe
INSERT INTO num_input_test(n1) VALUES ('5 . 0')
--# describe
INSERT INTO num_input_test(n1) VALUES ('5. 0   ')
--# describe
INSERT INTO num_input_test(n1) VALUES ('')
--# describe
INSERT INTO num_input_test(n1) VALUES (' N aN ')
--# describe
INSERT INTO num_input_test(n1) VALUES ('+NaN')
--# describe
INSERT INTO num_input_test(n1) VALUES ('-NaN')
--# describe
INSERT INTO num_input_test(n1) VALUES ('+ infinity')
--# describe
INSERT INTO num_input_test(n1) VALUES ('_123')
--# describe
INSERT INTO num_input_test(n1) VALUES ('123_')
--# describe
INSERT INTO num_input_test(n1) VALUES ('12__34')
--# describe
INSERT INTO num_input_test(n1) VALUES ('123_.456')
--# describe
INSERT INTO num_input_test(n1) VALUES ('123._456')
--# describe
INSERT INTO num_input_test(n1) VALUES ('1.2e_34')
--# describe
INSERT INTO num_input_test(n1) VALUES ('1.2e34_')
--# describe
INSERT INTO num_input_test(n1) VALUES ('1.2e3__4')
--# describe
INSERT INTO num_input_test(n1) VALUES ('0b1112')
--# describe
INSERT INTO num_input_test(n1) VALUES ('0c1112')
--# describe
INSERT INTO num_input_test(n1) VALUES ('0o12345678')
--# describe
INSERT INTO num_input_test(n1) VALUES ('0x1eg')
--# describe
INSERT INTO num_input_test(n1) VALUES ('0x12.34')
--# describe
INSERT INTO num_input_test(n1) VALUES ('0x__1234')
--# describe
INSERT INTO num_input_test(n1) VALUES ('0x1234_')
--# describe
INSERT INTO num_input_test(n1) VALUES ('0x12__34')
--# describe
SELECT * FROM num_input_test
--# describe
SELECT pg_input_is_valid('34.5', 'numeric')
--# describe
SELECT pg_input_is_valid('34xyz', 'numeric')
--# describe
SELECT pg_input_is_valid('1e400000', 'numeric')
--# describe
SELECT * FROM pg_input_error_info('1e400000', 'numeric')
--# describe
SELECT pg_input_is_valid('1234.567', 'numeric(8,4)')
--# describe
SELECT pg_input_is_valid('1234.567', 'numeric(7,4)')
--# describe
SELECT * FROM pg_input_error_info('1234.567', 'numeric(7,4)')
--# describe
SELECT * FROM pg_input_error_info('0x1234.567', 'numeric')
--# describe
select 4790999999999999999999999999999999999999999999999999999999999999999999999999999999999999 * 9999999999999999999999999999999999999999999999999999999999999999999999999999999999999999
--# describe
select 4789999999999999999999999999999999999999999999999999999999999999999999999999999999999999 * 9999999999999999999999999999999999999999999999999999999999999999999999999999999999999999
--# describe
select 4770999999999999999999999999999999999999999999999999999999999999999999999999999999999999 * 9999999999999999999999999999999999999999999999999999999999999999999999999999999999999999
--# describe
select 4769999999999999999999999999999999999999999999999999999999999999999999999999999999999999 * 9999999999999999999999999999999999999999999999999999999999999999999999999999999999999999
--# describe
select trim_scale((0.1 - 2e-16383) * (0.1 - 3e-16383))
--# describe
select 999999999999999999999::numeric/1000000000000000000000
--# describe
select div(999999999999999999999::numeric,1000000000000000000000)
--# describe
select mod(999999999999999999999::numeric,1000000000000000000000)
--# describe
select div(-9999999999999999999999::numeric,1000000000000000000000)
--# describe
select mod(-9999999999999999999999::numeric,1000000000000000000000)
--# describe
select div(-9999999999999999999999::numeric,1000000000000000000000)*1000000000000000000000 + mod(-9999999999999999999999::numeric,1000000000000000000000)
--# describe
select mod (70.0,70)
--# describe
select div (70.0,70)
--# describe
select 70.0 / 70
--# describe
select 12345678901234567890 % 123
--# describe
select 12345678901234567890 / 123
--# describe
select div(12345678901234567890, 123)
--# describe
select div(12345678901234567890, 123) * 123 + 12345678901234567890 % 123
--# describe
select sqrt(1.000000000000003::numeric)
--# describe
select sqrt(1.000000000000004::numeric)
--# describe
select sqrt(96627521408608.56340355805::numeric)
--# describe
select sqrt(96627521408608.56340355806::numeric)
--# describe
select sqrt(515549506212297735.073688290367::numeric)
--# describe
select sqrt(515549506212297735.073688290368::numeric)
--# describe
select sqrt(8015491789940783531003294973900306::numeric)
--# describe
select sqrt(8015491789940783531003294973900307::numeric)
--# describe
select 10.0 ^ -2147483648 as rounds_to_zero
--# describe
select 10.0 ^ -2147483647 as rounds_to_zero
--# describe
select 10.0 ^ 2147483647 as overflows
--# describe
select 117743296169.0 ^ 1000000000 as overflows
--# describe
select 3.789 ^ 21.0000000000000000
--# describe
select 3.789 ^ 35.0000000000000000
--# describe
select 1.2 ^ 345
--# describe
select 0.12 ^ (-20)
--# describe
select 1.000000000123 ^ (-2147483648)
--# describe
select coalesce(nullif(0.9999999999 ^ 23300000000000, 0), 0) as rounds_to_zero
--# describe
select round(((1 - 1.500012345678e-1000) ^ 1.45e1003) * 1e1000)
--# describe
select 0.12 ^ (-25)
--# describe
select 0.5678 ^ (-85)
--# describe
select coalesce(nullif(0.9999999999 ^ 70000000000000, 0), 0) as underflows
--# describe
select (-1.0) ^ 2147483646
--# describe
select (-1.0) ^ 2147483647
--# describe
select (-1.0) ^ 2147483648
--# describe
select (-1.0) ^ 1000000000000000
--# describe
select (-1.0) ^ 1000000000000001
--# describe
select n, 10.0 ^ n as "10^n", (10.0 ^ n) * (10.0 ^ (-n)) = 1 as ok
from generate_series(-20, 20) n
--# describe
select 0.0 ^ 0.0
--# describe
select (-12.34) ^ 0.0
--# describe
select 12.34 ^ 0.0
--# describe
select 0.0 ^ 12.34
--# describe
select 'NaN'::numeric ^ 'NaN'::numeric
--# describe
select 'NaN'::numeric ^ 0
--# describe
select 'NaN'::numeric ^ 1
--# describe
select 0 ^ 'NaN'::numeric
--# describe
select 1 ^ 'NaN'::numeric
--# describe
select 0.0 ^ (-12.34)
--# describe
select (-12.34) ^ 1.2
--# describe
select 32.1 ^ 9.8
--# describe
select 32.1 ^ (-9.8)
--# describe
select 12.3 ^ 45.6
--# describe
select 12.3 ^ (-45.6)
--# describe
select 1.234 ^ 5678
--# describe
select exp(0.0)
--# describe
select exp(1.0)
--# describe
select exp(1.0::numeric(71,70))
--# describe
select exp('nan'::numeric)
--# describe
select exp('inf'::numeric)
--# describe
select exp('-inf'::numeric)
--# describe
select coalesce(nullif(exp(-5000::numeric), 0), 0) as rounds_to_zero
--# describe
select coalesce(nullif(exp(-10000::numeric), 0), 0) as underflows
--# describe
select exp(32.999)
--# describe
select exp(-32.999)
--# describe
select exp(123.456)
--# describe
select exp(-123.456)
--# describe
select exp(1234.5678)
--# describe
select * from generate_series(0.0::numeric, 4.0::numeric)
--# describe
select * from generate_series(0.1::numeric, 4.0::numeric, 1.3::numeric)
--# describe
select * from generate_series(4.0::numeric, -1.5::numeric, -2.2::numeric)
--# describe
select * from generate_series(-100::numeric, 100::numeric, 0::numeric)
--# describe
select * from generate_series(-100::numeric, 100::numeric, 'nan'::numeric)
--# describe
select * from generate_series('nan'::numeric, 100::numeric, 10::numeric)
--# describe
select * from generate_series(0::numeric, 'nan'::numeric, 10::numeric)
--# describe
select * from generate_series('inf'::numeric, 'inf'::numeric, 10::numeric)
--# describe
select * from generate_series(0::numeric, 'inf'::numeric, 10::numeric)
--# describe
select * from generate_series(0::numeric, '42'::numeric, '-inf'::numeric)
--# describe
select (i / (10::numeric ^ 131071))::numeric(1,0)
	from generate_series(6 * (10::numeric ^ 131071),
			     9 * (10::numeric ^ 131071),
			     10::numeric ^ 131071) as a(i)
--# describe
select * from generate_series(1::numeric, 3::numeric) i, generate_series(i,3) j
--# describe
select * from generate_series(1::numeric, 3::numeric) i, generate_series(1,i) j
--# describe
select * from generate_series(1::numeric, 3::numeric) i, generate_series(1,5,i) j
--# describe
select ln(-12.34)
--# describe
select ln(0.0)
--# describe
select ln(1.2345678e-28)
--# describe
select ln(0.0456789)
--# describe
select ln(0.349873948359354029493948309745709580730482050975)
--# describe
select ln(0.99949452)
--# describe
select ln(1.00049687395)
--# describe
select ln(1234.567890123456789)
--# describe
select ln(5.80397490724e5)
--# describe
select ln(9.342536355e34)
--# describe
select log(-12.34)
--# describe
select log(0.0)
--# describe
select log(1.234567e-89)
--# describe
select log(3.4634998359873254962349856073435545)
--# describe
select log(9.999999999999999999)
--# describe
select log(10.00000000000000000)
--# describe
select log(10.00000000000000001)
--# describe
select log(590489.45235237)
--# describe
select log(-12.34, 56.78)
--# describe
select log(-12.34, -56.78)
--# describe
select log(12.34, -56.78)
--# describe
select log(0.0, 12.34)
--# describe
select log(12.34, 0.0)
--# describe
select log(1.0, 12.34)
--# describe
select log(1.23e-89, 6.4689e45)
--# describe
select log(0.99923, 4.58934e34)
--# describe
select log(1.000016, 8.452010e18)
--# describe
select log(3.1954752e47, 9.4792021e-73)
--# describe
select scale(numeric 'NaN')
--# describe
select scale(numeric 'inf')
--# describe
select scale(NULL::numeric)
--# describe
select scale(1.12)
--# describe
select scale(0)
--# describe
select scale(0.00)
--# describe
select scale(1.12345)
--# describe
select scale(110123.12475871856128)
--# describe
select scale(-1123.12471856128)
--# describe
select scale(-13.000000000000000)
--# describe
select min_scale(numeric 'NaN') is NULL
--# describe
select min_scale(numeric 'inf') is NULL
--# describe
select min_scale(0)
--# describe
select min_scale(0.00)
--# describe
select min_scale(1.0)
--# describe
select min_scale(1.1)
--# describe
select min_scale(1.12)
--# describe
select min_scale(1.123)
--# describe
select min_scale(1.1234)
--# describe
select min_scale(1.12345)
--# describe
select min_scale(1.1000)
--# describe
select min_scale(1e100)
--# describe
select trim_scale(numeric 'NaN')
--# describe
select trim_scale(numeric 'inf')
--# describe
select trim_scale(1.120)
--# describe
select trim_scale(0)
--# describe
select trim_scale(0.00)
--# describe
select trim_scale(1.1234500)
--# describe
select trim_scale(110123.12475871856128000)
--# describe
select trim_scale(-1123.124718561280000000)
--# describe
select trim_scale(-13.00000000000000000000)
--# describe
select trim_scale(1e100)
--# describe
SELECT SUM(9999::numeric) FROM generate_series(1, 100000)
--# describe
SELECT SUM((-9999)::numeric) FROM generate_series(1, 100000)
--# describe
INSERT INTO num_variance VALUES (0)
--# describe
INSERT INTO num_variance VALUES (3e-500)
--# describe
INSERT INTO num_variance VALUES (-3e-500)
--# describe
INSERT INTO num_variance VALUES (4e-500 - 1e-16383)
--# describe
INSERT INTO num_variance VALUES (-4e-500 + 1e-16383)
--# describe
SELECT trim_scale(variance(a) * 1e1000) FROM num_variance
--# describe
SELECT trim_scale(variance(a) * 1e1000) FROM num_variance
--# describe
DELETE FROM num_variance
--# describe
INSERT INTO num_variance SELECT 9e131071 + x FROM generate_series(1, 5) x
--# describe
SELECT variance(a) FROM num_variance
--# describe
SELECT variance(a) FROM num_variance
--# describe
SELECT a, b, gcd(a, b), gcd(a, -b), gcd(-b, a), gcd(-b, -a)
FROM (VALUES (0::numeric, 0::numeric),
             (0::numeric, numeric 'NaN'),
             (0::numeric, 46375::numeric),
             (433125::numeric, 46375::numeric),
             (43312.5::numeric, 4637.5::numeric),
             (4331.250::numeric, 463.75000::numeric),
             ('inf', '0'),
             ('inf', '42'),
             ('inf', 'inf')
     ) AS v(a, b)
--# describe
SELECT a,b, lcm(a, b), lcm(a, -b), lcm(-b, a), lcm(-b, -a)
FROM (VALUES (0::numeric, 0::numeric),
             (0::numeric, numeric 'NaN'),
             (0::numeric, 13272::numeric),
             (13272::numeric, 13272::numeric),
             (423282::numeric, 13272::numeric),
             (42328.2::numeric, 1327.2::numeric),
             (4232.820::numeric, 132.72000::numeric),
             ('inf', '0'),
             ('inf', '42'),
             ('inf', 'inf')
     ) AS v(a, b)
--# describe
SELECT lcm(9999 * (10::numeric)^131068 + (10::numeric^131068 - 1), 2)
--# describe
SELECT factorial(4)
--# describe
SELECT factorial(15)
--# describe
SELECT factorial(100000)
--# describe
SELECT factorial(0)
--# describe
SELECT factorial(-4)
--# describe
SELECT pg_lsn(23783416::numeric)
--# describe
SELECT pg_lsn(0::numeric)
--# describe
SELECT pg_lsn(18446744073709551615::numeric)
--# describe
SELECT pg_lsn(-1::numeric)
--# describe
SELECT pg_lsn(18446744073709551616::numeric)
--# describe
SELECT pg_lsn('NaN'::numeric)

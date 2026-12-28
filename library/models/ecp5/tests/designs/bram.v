// Block RAM in all widths and ways to write. Few address lines move, so that reads meet writes.
module ram #(parameter W = 18, A = 10, MODE = 0, REG = 0, SEED = 7) (
    input clk, clk2, we, re, re2, rst, input [A-1:0] wa, ra, input [W-1:0] d, output [W-1:0] q, q2);
    reg [W-1:0] mem [0:(1<<A)-1];
    integer i, j;
    // in two loops, because Yosys refuses long ones
    initial for (j = 0; j < (1 << (A-9)); j = j + 1) for (i = 0; i < 512; i = i + 1) mem[j*512+i] = (j*512+i) * SEED + (i >> 3);
    reg [W-1:0] a = 0, b = 0, b2 = 0;
    generate
        if (MODE == 0) begin always @(posedge clk) if (we) mem[wa] <= d; else if (re) a <= mem[wa]; end
        else if (MODE == 1) begin always @(posedge clk) if (re) begin a <= we ? d : mem[wa]; if (we) mem[wa] <= d; end end
        else begin always @(posedge clk) begin if (re) a <= mem[wa]; if (we) mem[wa] <= d; end end
    endgenerate
    always @(posedge clk2) if (re2) b <= mem[ra];
    always @(posedge clk2) if (rst) b2 <= 0; else b2 <= b;
    assign q = a, q2 = REG ? b2 : b;
endmodule
module top(input [63:0] in, output [71:0] out);
    wire clk = in[0], clk2 = in[1], we = in[2], re = in[3], re2 = in[4], rst = in[5];
    wire [35:0] d = in[41:6];
    wire [5:0] wa = in[47:42], ra = in[53:48];
    wire [2:0] pick = in[56:54];
    // the address lines that move are the lowest three and the highest three
    `define ADDRESS(x, A) {x[5:3], {(A-6){in[57]}}, x[2:0]}
    wire [35:0] a[0:7], b[0:7];
    ram #(.W(1),  .A(14), .MODE(2)) r0(clk, clk2, we, re, re2, rst, `ADDRESS(wa, 14), `ADDRESS(ra, 14), d[0:0], a[0][0:0], b[0][0:0]);
    ram #(.W(2),  .A(13), .MODE(0)) r1(clk, clk2, we, re, re2, rst, `ADDRESS(wa, 13), `ADDRESS(ra, 13), d[1:0], a[1][1:0], b[1][1:0]);
    ram #(.W(4),  .A(12), .MODE(1), .REG(1)) r2(clk, clk2, we, re, re2, rst, `ADDRESS(wa, 12), `ADDRESS(ra, 12), d[3:0], a[2][3:0], b[2][3:0]);
    ram #(.W(9),  .A(11), .MODE(2), .REG(1)) r3(clk, clk2, we, re, re2, rst, `ADDRESS(wa, 11), `ADDRESS(ra, 11), d[8:0], a[3][8:0], b[3][8:0]);
    ram #(.W(18), .A(10), .MODE(0)) r4(clk, clk2, we, re, re2, rst, `ADDRESS(wa, 10), `ADDRESS(ra, 10), d[17:0], a[4][17:0], b[4][17:0]);
    ram #(.W(18), .A(10), .MODE(1), .REG(1)) r5(clk, clk2, we, re, re2, rst, `ADDRESS(wa, 10), `ADDRESS(ra, 10), d[17:0], a[5][17:0], b[5][17:0]);
    assign a[0][35:1] = 0, b[0][35:1] = 0, a[1][35:2] = 0, b[1][35:2] = 0, a[2][35:4] = 0, b[2][35:4] = 0, a[3][35:9] = 0, b[3][35:9] = 0;
    assign a[4][35:18] = 0, b[4][35:18] = 0, a[5][35:18] = 0, b[5][35:18] = 0;
    // 36 bits with one port that writes and one that reads, and byte enables
    reg [35:0] wide [0:511];
    integer i;
    initial for (i = 0; i < 512; i = i + 1) wide[i] = i * 36'h1234567;
    reg [35:0] w = 0;
    wire [8:0] wwa = `ADDRESS(wa, 9), wra = `ADDRESS(ra, 9);
    always @(posedge clk) if (we) begin
        if (in[58]) wide[wwa][8:0] <= d[8:0];
        if (in[59]) wide[wwa][17:9] <= d[17:9];
        if (in[60]) wide[wwa][35:18] <= d[35:18];
    end
    always @(posedge clk2) if (re2) w <= wide[wra];
    assign a[6] = 0, b[6] = w, a[7] = 0, b[7] = 0;
    // a memory of two clocks and two writers
    assign out = {a[pick], b[pick]};
endmodule
